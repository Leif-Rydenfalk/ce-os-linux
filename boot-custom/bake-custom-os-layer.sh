#!/usr/bin/env bash
# [neon] author: neon
# Deterministic, zero-XFCE, real bootable Custom ce-os Overlay Layer Builder.
#
# Builds:
#   boot-custom/out/zzzzzz-ce-os-custom.squashfs         (zstd SquashFS overlay layer)
#   boot-custom/out/zzzzzz-ce-os-custom.squashfs.sha256  (SHA-256 checksum)
#   boot-custom/out/grub-bundle/                         (ready-to-drop GRUB theme + fonts + grub.cfg)
#   boot-custom/out/ce-os-custom-layer-manifest.json     (layer metadata & binary arch inventory)
#
# Usage:
#   ./bake-custom-os-layer.sh [--out-dir <dir>] [--bin-dir <dir>] [--skin <obsidian-glass>]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_DIR="${SCRIPT_DIR}/out"
BIN_DIR="${SCRIPT_DIR}/bin/linux-x86_64"
DEFAULT_SKIN="${CE_OS_DEFAULT_SKIN:-foreman-observatory}"
LAYER_VERSION="${CE_OS_LAYER_VERSION:-2026.12.17-r12}"

while [ $# -gt 0 ]; do
  case "$1" in
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    --bin-dir) BIN_DIR="$2"; shift 2 ;;
    --skin)    DEFAULT_SKIN="$2"; shift 2 ;;
    --version) LAYER_VERSION="$2"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--out-dir <dir>] [--bin-dir <dir>] [--skin <skin-id>] [--version <ver>]"
      exit 0
      ;;
    *) echo "[bake-custom-os-layer | neon] unknown arg: $1" >&2; exit 1 ;;
  esac
done

hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

if ! command -v mksquashfs >/dev/null 2>&1; then
  echo "[bake-custom-os-layer | neon] ERROR: mksquashfs not found in PATH" >&2
  exit 1
fi

# Verify core tracked native Linux binaries exist; install optional extra binaries when present
REQUIRED_BINS=(ce-installer ce-ota ce-market ce-datacenter-cell ce-thermald)
OPTIONAL_BINS=(ce-wayland-shell ce-gpu-fabric ce-comms cell-registry)
for b in "${REQUIRED_BINS[@]}"; do
  if [ ! -x "${BIN_DIR}/${b}" ]; then
    echo "[bake-custom-os-layer | neon] ERROR: missing executable Linux binary: ${BIN_DIR}/${b}" >&2
    exit 1
  fi
done

GRUB_BUNDLE="${OUT_DIR}/grub-bundle"
mkdir -p "$OUT_DIR"
# The stage is always a folder this run made, so removing it on exit can touch nothing else.
STAGE="$(mktemp -d "${OUT_DIR}/rootfs-stage.XXXXXX")"
chmod 0755 "$STAGE"
trap 'rm -rf -- "$STAGE"' EXIT
if [ -e "$GRUB_BUNDLE" ]; then
  mv -- "$GRUB_BUNDLE" "$(mktemp -d "${OUT_DIR}/old-grub-bundle.XXXXXX")/"
fi
mkdir -p "$GRUB_BUNDLE/boot/grub/themes/ce-os" "$GRUB_BUNDLE/boot/grub/fonts"

echo "[bake-custom-os-layer | neon] Staging rootfs in ${STAGE} (default skin=${DEFAULT_SKIN}) ..."

# Directory skeleton
mkdir -p \
  "${STAGE}/usr/local/bin" \
  "${STAGE}/usr/local/share/ce-os/skins" \
  "${STAGE}/usr/local/share/ce-os/tokens" \
  "${STAGE}/usr/local/share/ce-os/cells/ce-os-shell/.cell" \
  "${STAGE}/usr/local/share/ce-os/cells/ce-market/.cell" \
  "${STAGE}/usr/local/share/ce-os/cells/ce-thermal/.cell" \
  "${STAGE}/etc/systemd/system/sysinit.target.wants" \
  "${STAGE}/usr/share/plymouth/themes/ce-os" \
  "${STAGE}/usr/share/wayland-sessions" \
  "${STAGE}/usr/share/xsessions" \
  "${STAGE}/usr/share/applications" \
  "${STAGE}/usr/lib" \
  "${STAGE}/boot/grub/themes/ce-os" \
  "${STAGE}/boot/grub/fonts" \
  "${STAGE}/etc/ce-os/skins" \
  "${STAGE}/etc/ce-os/ota" \
  "${STAGE}/etc/ce-os/identity" \
  "${STAGE}/etc/greetd" \
  "${STAGE}/etc/lightdm/lightdm.conf.d" \
  "${STAGE}/etc/plymouth" \
  "${STAGE}/etc/initramfs-tools/hooks" \
  "${STAGE}/etc/default" \
  "${STAGE}/etc/grub.d" \
  "${STAGE}/etc/X11" \
  "${STAGE}/etc/xdg/autostart" \
  "${STAGE}/etc/calamares/modules" \
  "${STAGE}/etc/NetworkManager/conf.d" \
  "${STAGE}/etc/NetworkManager/system-connections" \
  "${STAGE}/etc/systemd/system/multi-user.target.wants" \
  "${STAGE}/etc/systemd/system/graphical.target.wants" \
  "${STAGE}/etc/systemd/system/network-online.target.wants" \
  "${STAGE}/etc/systemd/system/timers.target.wants" \
  "${STAGE}/etc/systemd/user/ce-os-wayland.target.wants" \
  "${STAGE}/etc/skel/.config/ce-os-shell" \
  "${STAGE}/etc/skel/.pi/agent" \
  "${STAGE}/etc/skel/.config/niri" \
  "${STAGE}/etc/skel/.config/cosmic/com.system76.CosmicTheme/v1" \
  "${STAGE}/var/cache/ce-os/release-cache" \
  "${STAGE}/var/lib/ce-os/market" \
  "${STAGE}/var/lib/ce-os/ota" \
  "${STAGE}/opt/ce-os/slots/a" \
  "${STAGE}/opt/ce-os/slots/b" \
  "${STAGE}/opt/ce-os/os-slots/a" \
  "${STAGE}/opt/ce-os/os-slots/b"

# 1. Install native Linux x86_64 binaries + compatibility symlink
for b in "${REQUIRED_BINS[@]}"; do
  install -m 0755 "${BIN_DIR}/${b}" "${STAGE}/usr/local/bin/${b}"
done
for b in "${OPTIONAL_BINS[@]}"; do
  [ -x "${BIN_DIR}/${b}" ] && install -m 0755 "${BIN_DIR}/${b}" "${STAGE}/usr/local/bin/${b}"
done
if [ -x "${STAGE}/usr/local/bin/ce-wayland-shell" ]; then
  ln -sfn ce-wayland-shell "${STAGE}/usr/local/bin/ce-os-shell"
fi

# 2. Install session, zero-touch Wi-Fi, mesh auto-join, GPU fabric, & ce-net Browser scripts
install -m 0755 "${REPO_ROOT}/desktop/wayland-shell/session/ce-os-session.sh" "${STAGE}/usr/local/bin/ce-os-session"
[ -f "${SCRIPT_DIR}/zero-touch/ce-os-boot-dispatch.sh" ] && install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-os-boot-dispatch.sh" "${STAGE}/usr/local/bin/ce-os-boot-dispatch"
[ -f "${SCRIPT_DIR}/zero-touch/ce-os-greeter-launch.sh" ] && install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-os-greeter-launch.sh" "${STAGE}/usr/local/bin/ce-os-greeter-launch"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-os-x11-kiosk.sh" "${STAGE}/usr/local/bin/ce-os-x11-kiosk"
[ -f "${SCRIPT_DIR}/zero-touch/ce-bwrap-check.sh" ] && install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-bwrap-check.sh" "${STAGE}/usr/local/bin/ce-bwrap-check"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-wifi-autoconnect.sh" "${STAGE}/usr/local/bin/ce-wifi-autoconnect"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-mesh-autojoin.sh" "${STAGE}/usr/local/bin/ce-mesh-autojoin"
[ -f "${SCRIPT_DIR}/zero-touch/ce-gpu-fabric-launch.sh" ] && install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-gpu-fabric-launch.sh" "${STAGE}/usr/local/bin/ce-gpu-fabric-launch"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-net-browser.sh" "${STAGE}/usr/local/bin/ce-net-browser"
ln -sfn ce-net-browser "${STAGE}/usr/local/bin/ce-browser"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-deploy.sh" "${STAGE}/usr/local/bin/ce-deploy"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-cell-launch.sh" "${STAGE}/usr/local/bin/ce-cell-launch"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-crash-report.sh" "${STAGE}/usr/local/bin/ce-crash-report"
[ -f "${SCRIPT_DIR}/zero-touch/ce-usb-bg-install.sh" ] && install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-usb-bg-install.sh" "${STAGE}/usr/local/bin/ce-usb-bg-install"
install -m 0644 "${SCRIPT_DIR}/zero-touch/pi-system-prompt.md" "${STAGE}/etc/ce-os/pi-system-prompt.md"
install -m 0644 "${SCRIPT_DIR}/zero-touch/pi-system-prompt.md" "${STAGE}/etc/skel/.pi/agent/APPEND_SYSTEM.md"
[ -f "${SCRIPT_DIR}/ce-ai-openclaw/prompts/openclaw-ce-net-system.md" ] && install -m 0644 "${SCRIPT_DIR}/ce-ai-openclaw/prompts/openclaw-ce-net-system.md" "${STAGE}/etc/ce-os/openclaw-ce-net-system.md"

# 2b. Install canonical skills (forbidding raw-IP ce://web/ links + Kindly vs Leif identity)
if [ -d "${SCRIPT_DIR}/skills" ]; then
  mkdir -p "${STAGE}/etc/skel/.agents/skills" "${STAGE}/usr/local/share/ce-os/skills"
  cp -a "${SCRIPT_DIR}/skills/." "${STAGE}/etc/skel/.agents/skills/"
  cp -a "${SCRIPT_DIR}/skills/." "${STAGE}/usr/local/share/ce-os/skills/"
fi

# 2c. Install instant-launch laptop .cell/ capabilities (Personal Cloud, Rust Build Farm, Fast Rust Browser, Waydroid,
#     Physical Jobs, Super-App Fulfillment, Mail Server, Bluetooth Tether, + fleet self-reproduce/universal cells)
mkdir -p "${STAGE}/opt/ce-os/cells"
if [ -d "${SCRIPT_DIR}/cells" ]; then
  cp -a "${SCRIPT_DIR}/cells/." "${STAGE}/opt/ce-os/cells/"
fi
for fleet_cell in \
  ai.openclaw.tab \
  ui.launchpad.store \
  registry.oss-apps \
  ui.corner.island \
  device.self-reproduce \
  device.setup.universal \
  device.limits.guard \
  device.crash.telemetry \
  net.bt.tether \
  net.bt.mesh \
  ai.llm.openrouter-bridge; do
  if [ -d "${REPO_ROOT}/cells/${fleet_cell}" ]; then
    mkdir -p "${STAGE}/opt/ce-os/cells/${fleet_cell}"
    cp -a "${REPO_ROOT}/cells/${fleet_cell}/." "${STAGE}/opt/ce-os/cells/${fleet_cell}/"
  fi
done
chmod +x "${STAGE}/opt/ce-os/cells/"*/{run,status,stop} 2>/dev/null || true
# Build-host leftovers (Python caches, the Mac-only sender binary) do not belong in the OS
find "${STAGE}/opt/ce-os/cells" \( -name '*.pyc' -o -name mac-bt-send \) -type f -delete
find "${STAGE}/opt/ce-os/cells" -name __pycache__ -type d -empty -delete

# 2c-ii. Install COSMIC desktop scripts, OpenCode config & system-wide Bluetooth PAC proxy fallback
if [ -d "${SCRIPT_DIR}/cosmic-desktop" ]; then
  mkdir -p "${STAGE}/usr/local/share/ce-os/cosmic-desktop"
  cp -a "${SCRIPT_DIR}/cosmic-desktop/." "${STAGE}/usr/local/share/ce-os/cosmic-desktop/"
  chmod +x "${STAGE}/usr/local/share/ce-os/cosmic-desktop/"*.sh 2>/dev/null || true
fi
if [ -d "${SCRIPT_DIR}/opencode" ]; then
  mkdir -p "${STAGE}/etc/ce-os/opencode" "${STAGE}/etc/skel/.config/opencode"
  cp -a "${SCRIPT_DIR}/opencode/." "${STAGE}/etc/ce-os/opencode/"
  [ -f "${SCRIPT_DIR}/opencode/opencode-ce-os.json" ] && install -m 0644 "${SCRIPT_DIR}/opencode/opencode-ce-os.json" "${STAGE}/etc/ce-os/opencode/opencode.json"
  [ -f "${SCRIPT_DIR}/opencode/opencode-ce-os.json" ] && install -m 0644 "${SCRIPT_DIR}/opencode/opencode-ce-os.json" "${STAGE}/etc/skel/.config/opencode/opencode.json"
  [ -f "${SCRIPT_DIR}/opencode/ce-kindly-tmux.sh" ] && install -m 0755 "${SCRIPT_DIR}/opencode/ce-kindly-tmux.sh" "${STAGE}/usr/local/bin/ce-kindly-tmux"
fi
if [ -f "${SCRIPT_DIR}/zero-touch/ce-bt-proxy.sh" ]; then
  mkdir -p "${STAGE}/etc/profile.d"
  install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-bt-proxy.sh" "${STAGE}/etc/profile.d/ce-bt-proxy.sh"
fi
if [ -f "${SCRIPT_DIR}/zero-touch/ce-device-heartbeat.sh" ]; then
  install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-device-heartbeat.sh" "${STAGE}/usr/local/bin/ce-device-heartbeat"
fi
if [ -f "${SCRIPT_DIR}/zero-touch/ce-publish-cloud.sh" ]; then
  install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-publish-cloud.sh" "${STAGE}/usr/local/bin/ce-publish-cloud"
fi
mkdir -p "${STAGE}/etc/opt/chrome/policies/managed" "${STAGE}/etc/chromium/policies/managed" "${STAGE}/etc/firefox/policies" "${STAGE}/usr/lib/firefox-esr/distribution"
cat > "${STAGE}/etc/opt/chrome/policies/managed/ce-bt-tether-proxy.json" <<'EOF'
{
  "ProxyMode": "pac_script",
  "ProxyPacUrl": "http://127.0.0.1:8118/proxy.pac"
}
EOF
cp -f "${STAGE}/etc/opt/chrome/policies/managed/ce-bt-tether-proxy.json" "${STAGE}/etc/chromium/policies/managed/ce-bt-tether-proxy.json"
cat > "${STAGE}/etc/firefox/policies/policies.json" <<'EOF'
{
  "policies": {
    "Proxy": {
      "Mode": "autoConfig",
      "AutoConfigURL": "http://127.0.0.1:8118/proxy.pac",
      "UseProxyForDNS": true
    }
  }
}
EOF
cp -f "${STAGE}/etc/firefox/policies/policies.json" "${STAGE}/usr/lib/firefox-esr/distribution/policies.json"

# 2d. Install optional prebuilt native binaries
for opt_bin in ce-resolve ce-agent ce-ops ce-chat ce-market-app ce-corner-island ce-ai-openclaw ce-launchpad ce-mail-server ce-jobs ce-jobs-app ce-fulfill ce-bt-tether ce-bt-mesh ce-openrouter-bridge; do
  if [ -x "${BIN_DIR}/${opt_bin}" ]; then
    install -m 0755 "${BIN_DIR}/${opt_bin}" "${STAGE}/usr/local/bin/${opt_bin}"
  fi
done
# Install systemd units for optional cells (guarded with ConditionPathExists to prevent 203/EXEC crash-loops!)
for cell_unit in \
  "${SCRIPT_DIR}/zero-touch/ce-usb-bg-install.service" \
  "${SCRIPT_DIR}/zero-touch/ce-device-heartbeat.service" \
  "${SCRIPT_DIR}/mail-server/ce-mail-server.service" \
  "${SCRIPT_DIR}/jobs-local/ce-jobs.service" \
  "${SCRIPT_DIR}/superapp-fulfill/ce-fulfill.service" \
  "${SCRIPT_DIR}/bt-tether/ce-bt-tether.service" \
  "${SCRIPT_DIR}/ota/ce-self-reproduce.service"; do
  if [ -f "$cell_unit" ]; then
    unit_name="$(basename "$cell_unit")"
    install -m 0644 "$cell_unit" "${STAGE}/etc/systemd/system/${unit_name}"
    exec_bin="$(sed -n 's/^ExecStart=\([^[:space:]]*\).*/\1/p' "$cell_unit" | head -n1)"
    if [ -n "$exec_bin" ] && ! grep -q '^ConditionPathExists=' "${STAGE}/etc/systemd/system/${unit_name}"; then
      sed -i "/^\[Unit\]/a ConditionPathExists=${exec_bin}" "${STAGE}/etc/systemd/system/${unit_name}"
    fi
    ln -sfn "/etc/systemd/system/${unit_name}" "${STAGE}/etc/systemd/system/multi-user.target.wants/${unit_name}"
  fi
done
for cell_timer in \
  "${SCRIPT_DIR}/ota/ce-self-reproduce.timer" \
  "${SCRIPT_DIR}/zero-touch/ce-device-heartbeat.timer"; do
  if [ -f "$cell_timer" ]; then
    tname="$(basename "$cell_timer")"
    install -m 0644 "$cell_timer" "${STAGE}/etc/systemd/system/${tname}"
    ln -sfn "/etc/systemd/system/${tname}" "${STAGE}/etc/systemd/system/timers.target.wants/${tname}"
  fi
done
if [ -x "${STAGE}/usr/local/bin/ce-resolve" ]; then
  mkdir -p "${STAGE}/opt/ce-os/cells/net.uri.resolve"
  ln -sfn /usr/local/bin/ce-resolve "${STAGE}/opt/ce-os/cells/net.uri.resolve/run"
fi
if [ -f "${SCRIPT_DIR}/grid-daemon/ce-grid-daemon.service" ]; then
  mkdir -p "${STAGE}/etc/systemd/user" "${STAGE}/etc/xdg/autostart"
  install -m 0644 "${SCRIPT_DIR}/grid-daemon/ce-grid-daemon.service" "${STAGE}/etc/systemd/user/ce-grid-daemon.service"
  cat > "${STAGE}/etc/xdg/autostart/ce-grid-daemon.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-grid-daemon
Comment=Smooth Native Rust X11 Auto-Tiling & Grid Manager (ce://wm/grid)
Exec=/usr/local/bin/ce-grid-daemon run
Terminal=false
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF
fi

# 3. Install all 7 hot-switchable OS skins (foreman-observatory default) + canonical Dark Observatory tokens
install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/skins/"*.toml "${STAGE}/usr/local/share/ce-os/skins/"
install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/skins/"*.toml "${STAGE}/etc/ce-os/skins/"
if [ -f "${REPO_ROOT}/desktop/wayland-shell/tokens/ce-os-observatory.json" ]; then
  install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/tokens/ce-os-observatory.json" "${STAGE}/usr/local/share/ce-os/tokens/ce-os-observatory.json"
  install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/tokens/observatory-hud.css" "${STAGE}/usr/local/share/ce-os/tokens/observatory-hud.css" 2>/dev/null || true
  install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/tokens/observatory-hud.js" "${STAGE}/usr/local/share/ce-os/tokens/observatory-hud.js" 2>/dev/null || true
fi
cp -f "${REPO_ROOT}/desktop/wayland-shell/skins/${DEFAULT_SKIN}.toml" "${STAGE}/etc/ce-os/skin.toml"
printf '%s\n' "${DEFAULT_SKIN}" > "${STAGE}/etc/ce-os/default-skin"

# Dual-interop cell manifests (.cell/dna.json + cell.toml)
install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/cell.toml" "${STAGE}/usr/local/share/ce-os/cells/ce-os-shell/cell.toml"
install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/.cell/dna.json" "${STAGE}/usr/local/share/ce-os/cells/ce-os-shell/.cell/dna.json"
cat > "${STAGE}/usr/local/share/ce-os/cells/ce-market/cell.toml" <<'EOF'
# [neon] author: neon — ce-net Marketplace & Capability Registry Cell
[cell]
id = "ce-market"
name = "ce-market"
version = "0.1.0"
capabilities = ["market.catalog", "ui.market", "ui.home"]
entrypoint = "/usr/local/bin/ce-market"
github_url = "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/market"
EOF
cat > "${STAGE}/usr/local/share/ce-os/cells/ce-market/.cell/dna.json" <<'EOF'
{
  "schema": "ce-dot/dna@1",
  "id": "ce-market",
  "capabilities": ["market.catalog", "ui.market", "ui.home"],
  "entrypoint": "/usr/local/bin/ce-market",
  "github_url": "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/market",
  "ephemeral_bind": true
}
EOF

# Pre-render default skin configs into /etc/skel using host ce-os-shell if available
HOST_SHELL_BIN="${REPO_ROOT}/desktop/wayland-shell/target/release/ce-os-shell"
if [ -x "$HOST_SHELL_BIN" ]; then
  XDG_CONFIG_HOME="${STAGE}/etc/skel/.config" "$HOST_SHELL_BIN" skin set "$DEFAULT_SKIN" >/dev/null 2>&1 || true
fi
cp -f "${STAGE}/etc/ce-os/skin.toml" "${STAGE}/etc/skel/.config/ce-os-shell/active-skin.toml"

# 4. Preserve working base LightDM + Xorg graphical display server!
# Never mask lightdm.service or xfce4-session.service when no native Wayland compositor
# (greetd + niri/cosmic-comp/cage) is packaged in base filesystem.squashfs; doing so drops
# real laptops straight to a text terminal on TTY1 with zero graphical UI!
# greetd.service is installed with ConditionPathExists=/usr/sbin/greetd for future Wayland base images.
cat > "${STAGE}/etc/greetd/config.toml" <<EOF
# [neon] author: neon — ce-os Wayland Greeter config (active only when /usr/sbin/greetd exists)
[terminal]
vt = 1

[default_session]
command = "/usr/local/bin/ce-os-boot-dispatch"
user = "root"
EOF

[ -f "${SCRIPT_DIR}/zero-touch/greetd.service" ] && install -m 0644 "${SCRIPT_DIR}/zero-touch/greetd.service" "${STAGE}/etc/systemd/system/greetd.service"

# Fullscreen Dark Observatory X11 kiosk session (optional fallback) + LightDM autologin into 100% Dark Observatory XFCE4 desktop
cat > "${STAGE}/usr/share/xsessions/ce-os-observatory.desktop" <<'EOF'
[Desktop Entry]
Name=ce-os Dark Observatory Kiosk
Comment=Fullscreen Dark Observatory ce-net Shell Kiosk
Exec=/usr/local/bin/ce-os-x11-kiosk
Type=Application
DesktopNames=ce-os
EOF

# Static LightDM defaults — NEVER hardcode autologin-user=user here!
# Live Lenovo hardware proof (defab-55448d6258f3):
#   - logind-check-graphical=false prevents LightDM from skipping Xorg when GPU init races logind
#   - /var/lib/lightdm/data must exist
#   - ce-desktop-always.service runs strictly Before=display-manager.service lightdm.service
#     on EVERY boot to write the verified existing desktop user (defab/user/owner), autologin group,
#     session, graphical.target, and GPU fallback.
mkdir -p "${STAGE}/var/lib/lightdm/data"
chmod 0750 "${STAGE}/var/lib/lightdm/data"

cat > "${STAGE}/etc/lightdm/lightdm.conf.d/99-ce-autologin.conf" <<'EOF'
# [neon] author: neon — Prevent LightDM logind/GPU graphical race on real laptop hardware
[LightDM]
logind-check-graphical=false
EOF

cat > "${STAGE}/etc/lightdm/lightdm.conf.d/99-ce-os-observatory.conf" <<'EOF'
# [neon] author: neon — LightDM Dark Observatory session defaults (autologin-user reconciled dynamically by ce-desktop-always.service)
[LightDM]
logind-check-graphical=false

[Seat:*]
autologin-user-timeout=0
autologin-session=xfce
user-session=xfce
greeter-session=lightdm-gtk-greeter
EOF

# Install pre-LightDM automatic desktop boot guard & guarantee default.target -> graphical.target
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-desktop-always.sh" "${STAGE}/usr/local/bin/ce-desktop-always"
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-desktop-always.service" "${STAGE}/etc/systemd/system/ce-desktop-always.service"
ln -sfn /etc/systemd/system/ce-desktop-always.service "${STAGE}/etc/systemd/system/graphical.target.wants/ce-desktop-always.service"
ln -sfn /etc/systemd/system/ce-desktop-always.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-desktop-always.service"
ln -sfn /lib/systemd/system/graphical.target "${STAGE}/etc/systemd/system/default.target"

cat > "${STAGE}/etc/lightdm/lightdm-gtk-greeter.conf" <<'EOF'
# [neon] author: neon — Dark Observatory LightDM greeter styling (#070807 ground + planetary wallpaper)
[greeter]
background=/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png
theme-name=CE-Observatory
icon-theme-name=CE-Observatory
font-name=Noto Sans 10
hide-user-image=true
panel-position=top
clock-format=%a %b %d · %H:%M
indicators=~host;~spacer;~clock;~spacer;~power
position=50%,center 50%,center
EOF

# 4b. Install shared Daylight/Observatory wallpapers, icons, auth-policy & theme assets
chmod +x "${SCRIPT_DIR}/observatory-desktop/install-observatory-desktop-ota.sh" \
         "${SCRIPT_DIR}/observatory-desktop/scripts/"*.sh
"${SCRIPT_DIR}/observatory-desktop/install-observatory-desktop-ota.sh" --root "$STAGE"

# 4c. Install System76 COSMIC Wayland Desktop + NVIDIA GTX 1650 Ti (60-120 FPS) when present
if [ -x "${SCRIPT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" ] || [ -f "${SCRIPT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" ]; then
  chmod +x "${SCRIPT_DIR}/cosmic-desktop/"*.sh 2>/dev/null || true
  "${SCRIPT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" --root "$STAGE"
fi

# Also mirror preinstall-profile.json into /etc/ce-os/ for quick lookup
[ -f "${REPO_ROOT}/cells/registry.oss-apps/preinstall-profile.json" ] && \
  install -m 0644 "${REPO_ROOT}/cells/registry.oss-apps/preinstall-profile.json" "${STAGE}/etc/ce-os/preinstall-profile.json"

# 4d. Install ce-bt-open, Corner Island cell manifest, Qwen4 WIN/LOSE test runner, and ConditionPathExists-guarded units for bridge & bt-mesh
mkdir -p "${STAGE}/usr/local/share/ce-os/tests" "${STAGE}/opt/ce-os/cells/ui.corner.island/.cell"
[ -f "${SCRIPT_DIR}/ce-corner-island/.cell/dna.json" ] && install -m 0644 "${SCRIPT_DIR}/ce-corner-island/.cell/dna.json" "${STAGE}/opt/ce-os/cells/ui.corner.island/.cell/dna.json"
[ -f "${SCRIPT_DIR}/ce-corner-island/ce-corner-island.desktop" ] && install -m 0644 "${SCRIPT_DIR}/ce-corner-island/ce-corner-island.desktop" "${STAGE}/etc/xdg/autostart/ce-corner-island.desktop"
[ -f "${SCRIPT_DIR}/bt-mesh/mac-ce-bt-open.py" ] && install -m 0755 "${SCRIPT_DIR}/bt-mesh/mac-ce-bt-open.py" "${STAGE}/usr/local/bin/ce-bt-open"
[ -f "${SCRIPT_DIR}/tests/ce-qwen4-bt-winlose.py" ] && install -m 0755 "${SCRIPT_DIR}/tests/ce-qwen4-bt-winlose.py" "${STAGE}/usr/local/share/ce-os/tests/ce-qwen4-bt-winlose.py"

cat > "${STAGE}/etc/systemd/system/ce-openrouter-bridge.service" <<'EOF'
[Unit]
Description=ce-os Local Qwen4-35B + OpenRouter Bridge (ce://llm/openrouter-bridge)
ConditionPathExists=/usr/local/bin/ce-openrouter-bridge
After=network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/ce-openrouter-bridge serve --bind 127.0.0.1:18435
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

cat > "${STAGE}/etc/systemd/system/ce-bt-mesh.service" <<'EOF'
[Unit]
Description=ce-os ce-scale Bluetooth Mesh Transport & ce:// Site Host (ce://bt/mesh)
ConditionPathExists=/usr/local/bin/ce-bt-mesh
After=bluetooth.target network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/ce-bt-mesh serve --bind 127.0.0.1:0
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

ln -sfn /etc/systemd/system/ce-openrouter-bridge.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-openrouter-bridge.service"
ln -sfn /etc/systemd/system/ce-bt-mesh.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-bt-mesh.service"

# Pin fleet Ed25519 trust anchor for fail-closed Bluetooth Wi-Fi sharing (/etc/ce-os/bt-trusted-peers.json)
mkdir -p "${STAGE}/etc/ce-os"
if [ -s "${SCRIPT_DIR}/ota/release-signer.pub" ]; then
  REL_PK="$(tr -d ' \r\n' < "${SCRIPT_DIR}/ota/release-signer.pub")"
  printf '{"schema":"ce-bt-trusted-peers/v1","pubkeys":["%s"]}\n' "$REL_PK" > "${STAGE}/etc/ce-os/bt-trusted-peers.json"
  chmod 0644 "${STAGE}/etc/ce-os/bt-trusted-peers.json"
fi

# Default passwordless auth policy (Leif directive: zero password prompts on install/daily use; 1-Click Approval Button default)
mkdir -p "${STAGE}/etc/ce-os"
cat > "${STAGE}/etc/ce-os/auth-policy.json" <<'EOF'
{
  "mode": "approval_button",
  "password_required": false,
  "password_configurable": true,
  "autologin": true
}
EOF
chmod 0644 "${STAGE}/etc/ce-os/auth-policy.json"

# [neon][CRIT-05][BLOCKER-OS-4] 4 GB RAM OOM resilience: 50% zstd zRAM swap + tuned sysctl + active zRAM unit + earlyoom/ce-oom-guard daemon
mkdir -p "${STAGE}/etc/systemd" "${STAGE}/etc/sysctl.d" "${STAGE}/etc/default"
cat > "${STAGE}/etc/systemd/zram-generator.conf" <<'EOF'
# [neon] 50% RAM zstd compressed zRAM swap for 4 GB RAM laptops
[zram0]
zram-size = min(ram / 2, 4096)
compression-algorithm = zstd
swap-priority = 100
EOF
cat > "${STAGE}/etc/sysctl.d/99-ce-os-zram.conf" <<'EOF'
# [neon] Optimal zRAM paging for 4 GB RAM laptops
vm.swappiness = 120
vm.page-cluster = 0
vm.watermark_boost_factor = 0
EOF
cat > "${STAGE}/usr/local/bin/ce-zram-setup" <<'EOF'
#!/bin/sh
# [neon][BLOCKER-OS-4] Activate 50% RAM zstd zRAM swap on boot (zero dependency on systemd-zram-generator package)
set -eu
grep -q '/dev/zram0' /proc/swaps 2>/dev/null && exit 0
modprobe zram num_devices=1 2>/dev/null || exit 0
[ -d /sys/block/zram0 ] || exit 0
MEM_KB=$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || echo 0)
[ "${MEM_KB:-0}" -gt 0 ] || exit 0
ZRAM_BYTES=$(( (MEM_KB / 2) * 1024 ))
[ "$ZRAM_BYTES" -lt 268435456 ] && ZRAM_BYTES=268435456
[ "$ZRAM_BYTES" -gt 4294967296 ] && ZRAM_BYTES=4294967296
echo zstd > /sys/block/zram0/comp_algorithm 2>/dev/null || echo lz4 > /sys/block/zram0/comp_algorithm 2>/dev/null || true
echo "$ZRAM_BYTES" > /sys/block/zram0/disksize
mkswap /dev/zram0 >/dev/null 2>&1
swapon -p 100 /dev/zram0
sysctl -w vm.swappiness=120 vm.page-cluster=0 vm.watermark_boost_factor=0 >/dev/null 2>&1 || true
printf '[ce-zram-setup | neon] activated %s bytes zRAM swap\n' "$ZRAM_BYTES"
EOF
chmod 0755 "${STAGE}/usr/local/bin/ce-zram-setup"
cat > "${STAGE}/etc/systemd/system/ce-zram-swap.service" <<'EOF'
# [neon][BLOCKER-OS-4] Self-contained 50% RAM zstd zRAM swap activation
[Unit]
Description=ce-net 50% RAM zstd zRAM swap for 4 GB laptops [neon]
DefaultDependencies=no
After=local-fs.target
Before=multi-user.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/bin/ce-zram-setup
MemoryMax=32M

[Install]
WantedBy=multi-user.target
EOF
ln -sfn /etc/systemd/system/ce-zram-swap.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-zram-swap.service"

cat > "${STAGE}/etc/default/earlyoom" <<'EOF'
# [neon] Protect core ce-net & OS daemons; shed heavy browser/hydrator first under 4 GB OOM
EARLYOOM_ARGS="-r 60 -m 5 -s 10 --avoid '(^|/)(systemd|ce-thermald|ce-scale|ce-door|ce-market|ce-reverse-access|sshd)$' --prefer '(^|/)(chromium|firefox|ce-hydrate)$'"
EOF
cat > "${STAGE}/usr/local/bin/ce-oom-guard" <<'EOF'
#!/bin/sh
# [neon][BLOCKER-OS-4] Active OOM guard for 4 GB RAM laptops:
# Delegates to earlyoom when installed, otherwise runs a self-contained low-memory protector
# that shields core ce-net & OS daemons and sheds heavy browser/hydrator workloads before kernel OOM freeze.
set -eu
if command -v earlyoom >/dev/null 2>&1; then
  exec earlyoom -r 60 -m 5 -s 10 \
    --avoid '(^|/)(systemd|ce-thermald|ce-scale|ce-door|ce-market|ce-reverse-access|ce-sovereign|ce-ota|sshd)$' \
    --prefer '(^|/)(chromium|firefox|ce-hydrate|WebKitWebProcess)$'
fi
printf '[ce-oom-guard | neon] earlyoom binary absent; running built-in 4 GB OOM guard\n' >&2
while true; do
  STATUS="$(awk '
    /^MemTotal:/     { mt = $2 }
    /^MemAvailable:/ { ma = $2 }
    /^SwapTotal:/    { st = $2 }
    /^SwapFree:/     { sf = $2 }
    END {
      if (mt <= 0) { print "ok"; exit }
      mem_pct  = (ma * 100) / mt
      swap_pct = (st > 0) ? ((sf * 100) / st) : 0
      if (mem_pct < 5 && (st == 0 || swap_pct < 10)) {
        printf "critical %.1f %.1f\n", mem_pct, swap_pct
      } else {
        print "ok"
      }
    }
  ' /proc/meminfo 2>/dev/null || echo ok)"
  case "$STATUS" in
    critical*)
      VICTIM="$(awk -v self="$$" '
        BEGIN { best_pref_pid = 0; best_pref_rss = 0; best_any_pid = 0; best_any_rss = 0 }
        {
          pid = $1; rss = $2; comm = $3
          if (pid <= 1 || pid == self) next
          if (comm ~ /^(systemd|init|kthreadd|dbus-daemon|NetworkManager|sshd|ce-thermald|ce-scale|ce-door|ce-market|ce-reverse-access|ce-sovereign|ce-ota|ce-oom-guard)/) next
          if (comm ~ /^(chromium|chrome|firefox|ce-hydrate|WebKitWebProcess|electron|node)/) {
            if (rss > best_pref_rss) { best_pref_rss = rss; best_pref_pid = pid }
          } else if (rss > best_any_rss) {
            best_any_rss = rss; best_any_pid = pid
          }
        }
        END {
          if (best_pref_pid > 0) print best_pref_pid
          else if (best_any_pid > 0) print best_any_pid
        }
      ' <<PROCS
$(for p in /proc/[0-9]*; do
    pid="${p#/proc/}"
    [ -r "$p/comm" ] && [ -r "$p/statm" ] || continue
    comm="$(cat "$p/comm" 2>/dev/null | tr ' ' '_' || continue)"
    rss="$(awk '{print $2}' "$p/statm" 2>/dev/null || echo 0)"
    printf '%s %s %s\n' "$pid" "${rss:-0}" "$comm"
  done)
PROCS
)"
      if [ -n "$VICTIM" ]; then
        printf '[ce-oom-guard | neon] %s — terminating pid=%s to protect ce-net daemons\n' "$STATUS" "$VICTIM" >&2
        kill -TERM "$VICTIM" 2>/dev/null || true
        sleep 2
        kill -KILL "$VICTIM" 2>/dev/null || true
      fi
      ;;
  esac
  sleep 5
done
EOF
chmod 0755 "${STAGE}/usr/local/bin/ce-oom-guard"
cat > "${STAGE}/etc/systemd/system/ce-oom-guard.service" <<'EOF'
# [neon][BLOCKER-OS-4] Active 4 GB RAM OOM guard (earlyoom or built-in fallback)
[Unit]
Description=ce-net Active OOM Guard for 4 GB Laptops [neon]
After=local-fs.target ce-zram-swap.service

[Service]
Type=simple
ExecStart=/usr/local/bin/ce-oom-guard
Restart=always
RestartSec=3
OOMScoreAdjust=-900
MemoryMax=32M

[Install]
WantedBy=multi-user.target
EOF
ln -sfn /etc/systemd/system/ce-oom-guard.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-oom-guard.service"

# [neon][CRIT-01] Dead-CMOS 0271 clock floor guard (prevents 1970/2000 boot from breaking OTA/caps before NTP syncs)
cat > "${STAGE}/usr/local/bin/ce-clock-heal" <<'EOF'
#!/usr/bin/env sh
# [neon] Dead-CMOS 0271 floor clock guard: if RTC < 2024-01-01, advance to build floor (>= 2026-12-01)
set -eu
NOW="$(date -u +%s 2>/dev/null || echo 0)"
FLOOR=1796083200
if [ "$NOW" -lt 1704067200 ]; then
  date -u -s "@${FLOOR}" >/dev/null 2>&1 || true
  printf '[ce-clock-heal | neon] CMOS clock was %s (<2024); stepped to safe build floor %s\n' "$NOW" "$FLOOR"
fi
exit 0
EOF
chmod 0755 "${STAGE}/usr/local/bin/ce-clock-heal"
cat > "${STAGE}/etc/systemd/system/ce-clock-heal.service" <<'EOF'
# [neon] Dead-CMOS 0271 floor clock guard before OTA & mesh services
[Unit]
Description=ce-os Dead-CMOS Clock Floor Guard [neon]
DefaultDependencies=no
After=local-fs.target
Before=ce-ota.service ce-mesh-autojoin.service ce-market.service

[Service]
Type=oneshot
ExecStart=/usr/local/bin/ce-clock-heal
RemainAfterExit=yes
MemoryMax=32M

[Install]
WantedBy=multi-user.target
EOF
ln -sfn /etc/systemd/system/ce-clock-heal.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-clock-heal.service"

# Wave-1 RT-6: bubblewrap (bwrap) availability check hook (when present)
if [ -f "${SCRIPT_DIR}/zero-touch/ce-bwrap-check.service" ]; then
  install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-bwrap-check.service" "${STAGE}/etc/systemd/system/ce-bwrap-check.service"
  ln -sfn /etc/systemd/system/ce-bwrap-check.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-bwrap-check.service"
fi

install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/session/systemd/ce-os-shell.service" "${STAGE}/etc/systemd/user/ce-os-shell.service"
install -m 0644 "${REPO_ROOT}/desktop/wayland-shell/session/systemd/ce-os-wayland.target" "${STAGE}/etc/systemd/user/ce-os-wayland.target"
ln -sfn ../ce-os-shell.service "${STAGE}/etc/systemd/user/ce-os-wayland.target.wants/ce-os-shell.service"

# Zero-touch Wi-Fi auto-connect + 20s roaming & infinite autoconnect-retries=0 guard
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-wifi-autoconnect.service" "${STAGE}/etc/systemd/system/ce-wifi-autoconnect.service"
ln -sfn /etc/systemd/system/ce-wifi-autoconnect.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-wifi-autoconnect.service"
ln -sfn /etc/systemd/system/ce-wifi-autoconnect.service "${STAGE}/etc/systemd/system/network-online.target.wants/ce-wifi-autoconnect.service"
install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-wifi-roam.sh" "${STAGE}/usr/local/bin/ce-wifi-roam"
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-wifi-roam.service" "${STAGE}/etc/systemd/system/ce-wifi-roam.service"
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-wifi-roam.timer" "${STAGE}/etc/systemd/system/ce-wifi-roam.timer"
ln -sfn /etc/systemd/system/ce-wifi-roam.timer "${STAGE}/etc/systemd/system/timers.target.wants/ce-wifi-roam.timer"

# Instant Mesh Auto-Join & Live Compute Unit
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-mesh-autojoin.service" "${STAGE}/etc/systemd/system/ce-mesh-autojoin.service"
ln -sfn /etc/systemd/system/ce-mesh-autojoin.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-mesh-autojoin.service"
ln -sfn /etc/systemd/system/ce-mesh-autojoin.service "${STAGE}/etc/systemd/system/graphical.target.wants/ce-mesh-autojoin.service"

# Built-in Local + Mesh Marketplace & Capability Registry (zero hardcoded ports)
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-market.service" "${STAGE}/etc/systemd/system/ce-market.service"
ln -sfn /etc/systemd/system/ce-market.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-market.service"
ln -sfn /etc/systemd/system/ce-market.service "${STAGE}/etc/systemd/system/graphical.target.wants/ce-market.service"

# GPU & Compute Fabric daemon (zero hardcoded ports)
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-gpu-fabric.service" "${STAGE}/etc/systemd/system/ce-gpu-fabric.service"
ln -sfn /etc/systemd/system/ce-gpu-fabric.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-gpu-fabric.service"

# Fundamental Always-On Thermal Governor (ce://thermal/governor) — prevents overheating on ALL laptops!
install -m 0644 "${SCRIPT_DIR}/thermal/cell.toml" "${STAGE}/usr/local/share/ce-os/cells/ce-thermal/cell.toml"
install -m 0644 "${SCRIPT_DIR}/thermal/.cell/dna.json" "${STAGE}/usr/local/share/ce-os/cells/ce-thermal/.cell/dna.json"
install -m 0644 "${SCRIPT_DIR}/thermal/.cell/CELL.md" "${STAGE}/usr/local/share/ce-os/cells/ce-thermal/.cell/CELL.md"
install -m 0644 "${SCRIPT_DIR}/thermal/ce-thermald.service" "${STAGE}/etc/systemd/system/ce-thermald.service"
ln -sfn /etc/systemd/system/ce-thermald.service "${STAGE}/etc/systemd/system/sysinit.target.wants/ce-thermald.service"
ln -sfn /etc/systemd/system/ce-thermald.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-thermald.service"
mkdir -p "${STAGE}/etc/modprobe.d"
printf "options thinkpad_acpi fan_control=1\n" > "${STAGE}/etc/modprobe.d/99-ce-thinkpad-fan.conf"
for sl in ce-compute ce-agent ce-build; do
  cat > "${STAGE}/etc/systemd/system/${sl}.slice" <<SLICE_EOF
[Unit]
Description=ce-os Thermally Governed Slice (${sl})
Before=slices.target

[Slice]
CPUAccounting=yes
MemoryAccounting=yes
SLICE_EOF
done

# Local ce.comms v0.3.6 hub (zero-token Ed25519 PoP auth, chat, profiles, social feed)
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-comms.service" "${STAGE}/etc/systemd/system/ce-comms.service"
ln -sfn /etc/systemd/system/ce-comms.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-comms.service"

# Live #systems crash & health telemetry timer
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-crash-report.service" "${STAGE}/etc/systemd/system/ce-crash-report.service"
install -m 0644 "${SCRIPT_DIR}/zero-touch/ce-crash-report.timer" "${STAGE}/etc/systemd/system/ce-crash-report.timer"
ln -sfn /etc/systemd/system/ce-crash-report.timer "${STAGE}/etc/systemd/system/timers.target.wants/ce-crash-report.timer"

# Keep the logs of a crash; reboot after a panic or a freeze
bash "${SCRIPT_DIR}/zero-touch/ce-crash-recovery-install.sh" "${STAGE}"

# Remote OTA units (remote pull + timer + 120s watchdog + LAN release-cache + Observatory desktop OTA sync)
install -m 0755 "${SCRIPT_DIR}/ota/ce-ota-sync.sh" "${STAGE}/usr/local/bin/ce-ota-sync"
install -m 0644 "${SCRIPT_DIR}/ota/ce-ota.service" "${STAGE}/etc/systemd/system/ce-ota.service"
install -m 0644 "${SCRIPT_DIR}/ota/ce-ota.timer" "${STAGE}/etc/systemd/system/ce-ota.timer"
install -m 0644 "${SCRIPT_DIR}/ota/ce-ota-watchdog.service" "${STAGE}/etc/systemd/system/ce-ota-watchdog.service"
install -m 0644 "${SCRIPT_DIR}/ota/ce-ota-cache.service" "${STAGE}/etc/systemd/system/ce-ota-cache.service"
install -m 0644 "${SCRIPT_DIR}/ota/ce-observatory-ota-sync.service" "${STAGE}/etc/systemd/system/ce-observatory-ota-sync.service"
ln -sfn /etc/systemd/system/ce-ota.timer "${STAGE}/etc/systemd/system/timers.target.wants/ce-ota.timer"
ln -sfn /etc/systemd/system/ce-ota-watchdog.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-ota-watchdog.service"
ln -sfn /etc/systemd/system/ce-ota-cache.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-ota-cache.service"
ln -sfn /etc/systemd/system/ce-observatory-ota-sync.service "${STAGE}/etc/systemd/system/multi-user.target.wants/ce-observatory-ota-sync.service"
ln -sfn a "${STAGE}/opt/ce-os/slots/current"
ln -sfn a "${STAGE}/opt/ce-os/os-slots/current"

# Default Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN OTA config
cat > "${STAGE}/etc/ce-os/ota/channels.conf" <<'EOF'
# [neon] author: neon — ce-ota Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN Cache
# Tier 1: Up to 10 Designated Seed Laptops (shuffled, zero single-point-of-failure)
# Tier 2: Opportunistic LAN Peer Caches (emergent ce://ota/cache via UDP multicast + cell.registry — zero hardcoded HTTP ports)
# Tier 3: Hybrid Cloud WAN HTTPS (GitHub Release CDN + ce-net.com/ota)
MANIFEST_URLS=https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/latest-manifest.json https://ce-net.com/ota/latest-manifest.json
CE_OTA_SEED_COUNT=10
EOF
chmod 0644 "${STAGE}/etc/ce-os/ota/channels.conf"

cat > "${STAGE}/etc/ce-os/ota/seed-laptops.conf" <<'EOF'
# [neon] author: neon — Optional explicit list of up to 10 designated OTA seed laptops (emergent ce://ota/cache endpoints or host:port, one per line).
# When empty (default), ce-ota-sync dynamically discovers LAN peers via ce://ota/cache UDP multicast + deterministic seed ring.
EOF
chmod 0644 "${STAGE}/etc/ce-os/ota/seed-laptops.conf"

# Pin Ed25519 release-signer public key in rootfs so every onboarded laptop verifies signed remote OTA automatically
mkdir -p "${OUT_DIR}/ota-channel"
if [ -s "${SCRIPT_DIR}/ota/release-signer.pub" ]; then
  install -m 0644 "${SCRIPT_DIR}/ota/release-signer.pub" "${STAGE}/etc/ce-os/ota/release-signer.pub"
  install -m 0644 "${SCRIPT_DIR}/ota/release-signer.pub" "${OUT_DIR}/ota-channel/release-signer.pub"
elif [ -s "${OUT_DIR}/ota-channel/release-signer.pub" ]; then
  install -m 0644 "${OUT_DIR}/ota-channel/release-signer.pub" "${STAGE}/etc/ce-os/ota/release-signer.pub"
fi

# NetworkManager autoconnect tuning + instant Ethernet DHCP
cat > "${STAGE}/etc/NetworkManager/conf.d/10-ce-os-autoconnect.conf" <<'EOF'
# [neon] author: neon — Zero-touch Wi-Fi & Ethernet autoconnect
[main]
plugins=keyfile

[ifupdown]
managed=true

[device]
wifi.scan-rand-mac-address=no
EOF

cat > "${STAGE}/etc/NetworkManager/system-connections/ce-eth-auto.nmconnection" <<'EOF'
[connection]
id=ce-eth-auto
uuid=c3050000-0000-4000-8000-000000000001
type=ethernet
autoconnect=true
autoconnect-priority=110

[ipv4]
method=auto

[ipv6]
method=auto
EOF
chmod 0600 "${STAGE}/etc/NetworkManager/system-connections/ce-eth-auto.nmconnection"

# 6. Neutralize noisy stock XFCE popups while PRESERVING ce-home.desktop (session.py -> Calamares GUI on ceinstall=1, ce-home GUI on live/installed desktop!)
XFCE_AUTOSTARTS=(
  xfce4-tips-autostart.desktop
  xscreensaver.desktop
  light-locker.desktop
  calamares-desktop-icon.desktop
)
for desk in "${XFCE_AUTOSTARTS[@]}"; do
  cat > "${STAGE}/etc/xdg/autostart/${desk}" <<EOF
[Desktop Entry]
Type=Application
Name=Disabled by ce-os (${desk})
Hidden=true
NoDisplay=true
X-GNOME-Autostart-enabled=false
EOF
done

# Ensure Calamares unpackfs (if invoked) ALSO unpacks our top custom OS layer onto the target SSD
cat > "${STAGE}/etc/calamares/modules/unpackfs.conf" <<'EOF'
---
unpack:
    - source: "/run/live/medium/live/filesystem.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zz-ce.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zzz-office.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zzzz-locations.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zzzzz-defab.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zzzzzz-compute.squashfs"
      sourcefs: "squashfs"
      destination: ""
    - source: "/run/live/medium/live/zzzzzzz-ce-os-custom.squashfs"
      sourcefs: "squashfs"
      destination: ""
EOF

# Passwordless install & auto-login by default in Calamares (password strictly optional, configurable later in Settings)
cat > "${STAGE}/etc/calamares/modules/users.conf" <<'EOF'
---
# [neon] author: neon — ce-os Default Passwordless Auto-Login + 1-Click Approval Button Policy
# Laptop owner NEVER has to choose a password on install or daily use.
defaultGroups:
    - name: users
      must_exist: true
      system: true
    - cdrom
    - floppy
    - sudo
    - audio
    - dip
    - video
    - plugdev
    - netdev
    - render
autologinGroup: autologin
doAutologin: true
sudoersGroup: sudo
sudoersConfigureWithGroup: true
setRootPassword: false
doReusePassword: false
allowWeakPasswords: true
allowWeakPasswordsDefault: true
passwordRequirements:
    nonEmpty: false
    minLength: 0
userShell: /bin/bash
EOF

# Custom ce-os Wayland session, ce-net Browser default handler, & native desktop launchers
cat > "${STAGE}/usr/share/wayland-sessions/ce-os.desktop" <<'EOF'
[Desktop Entry]
Name=ce-os Sovereign Wayland Shell
Comment=Native Rust Wayland Shell (obsidian-glass + 5 hot-switchable skins)
Exec=/usr/local/bin/ce-os-session
Type=Application
DesktopNames=ce-os
EOF

cat > "${STAGE}/usr/share/applications/ce-net-browser.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-net Browser & Marketplace
GenericName=Sovereign Mesh Browser
Comment=Browse ce://home, ce://market, install .cell apps, share capabilities, and contribute on GitHub
Exec=/usr/local/bin/ce-net-browser %u
Terminal=false
Categories=Network;WebBrowser;System;
MimeType=x-scheme-handler/ce;x-scheme-handler/http;x-scheme-handler/https;text/html;
StartupNotify=true
EOF

cat > "${STAGE}/usr/share/applications/ce-installer.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Install ce-os
Comment=Native Rust 4-Step ce-os Installer & Skin Picker
Exec=/usr/local/bin/ce-installer wizard
Terminal=true
Categories=System;
EOF

cat > "${STAGE}/usr/share/applications/ce-skin-switcher.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Switch ce-os Skin
Comment=Zero-restart hot-switch between obsidian-glass, nairobi-solar, nordic-mono, defab-tactical, shop-host, school-studio
Exec=/usr/local/bin/ce-wayland-shell skin cycle
Terminal=false
Categories=Settings;DesktopSettings;
EOF

cat > "${STAGE}/etc/xdg/mimeapps.list" <<'EOF'
[Default Applications]
x-scheme-handler/ce=ce-net-browser.desktop
x-scheme-handler/http=ce-net-browser.desktop
x-scheme-handler/https=ce-net-browser.desktop
text/html=ce-net-browser.desktop
EOF

# Workspace launcher (ce-workspace-launch.desktop installed by install-observatory-desktop-ota.sh)
# populates all 4 workspaces [OBS=ce://ops/dashboard, DEV=xfce4-terminal, COMMS=ce://comms/hub, MESH=ce://market]
rm -f "${STAGE}/etc/xdg/autostart/ce-net-browser-welcome.desktop"

# 7. Custom Plymouth Boot Splash Theme (/usr/share/plymouth/themes/ce-os + plymouthd.conf)
cp -f "${SCRIPT_DIR}/plymouth/ce-os-splash/ce-os.plymouth" "${STAGE}/usr/share/plymouth/themes/ce-os/"
cp -f "${SCRIPT_DIR}/plymouth/ce-os-splash/ce-os.script" "${STAGE}/usr/share/plymouth/themes/ce-os/"
compgen -G "${SCRIPT_DIR}/plymouth/ce-os-splash/*.png" >/dev/null 2>&1 && cp -f "${SCRIPT_DIR}/plymouth/ce-os-splash/"*.png "${STAGE}/usr/share/plymouth/themes/ce-os/" || true
install -m 0755 "${SCRIPT_DIR}/plymouth/ce-os-splash/initramfs-hook-ce-os-plymouth" "${STAGE}/etc/initramfs-tools/hooks/ce-os-plymouth"
cat > "${STAGE}/etc/plymouth/plymouthd.conf" <<'EOF'
# [neon] author: neon — ce-os Plymouth Orbital Boot Splash
[Daemon]
Theme=ce-os
ShowDelay=0
DeviceTimeout=5
EOF

# 8. Custom OS Branding (/etc/os-release, /usr/lib/os-release, /etc/motd, /etc/issue) — ZERO stock Debian!
cat > "${STAGE}/etc/os-release" <<'EOF'
NAME="ce-os"
PRETTY_NAME="ce-os 2026.12 (Sovereign Mesh)"
ID=ce-os
ID_LIKE=debian
VERSION_ID="2026.12"
VERSION="2026.12 (Sovereign Mesh)"
VERSION_CODENAME=sovereign
HOME_URL="https://ce-net.com"
SUPPORT_URL="https://github.com/Leif-Rydenfalk/ce-os-linux"
BUG_REPORT_URL="https://github.com/Leif-Rydenfalk/ce-os-linux/issues"
ANSI_COLOR="1;36"
LOGO=ce-os
EOF
cp -f "${STAGE}/etc/os-release" "${STAGE}/usr/lib/os-release"

cat > "${STAGE}/etc/motd" <<'EOF'

  ██████╗███████╗       ██████╗ ███████╗
 ██╔════╝██╔════╝      ██╔═══██╗██╔════╝
 ██║     █████╗  █████╗██║   ██║███████╗
 ██║     ██╔══╝  ╚════╝██║   ██║╚════██║
 ╚██████╗███████╗      ╚██████╔╝███████║
  ╚═════╝╚══════╝       ╚═════╝ ╚══════╝
  ce-os 2026.12 (Dark Observatory) · ce-net Ed25519 Sovereign Mesh

  Skins:   ce-wayland-shell skin list | set <foreman-observatory|obsidian-glass|nairobi-solar|nordic-mono|defab-tactical|shop-host|school-studio>
  Browser: ce-net-browser ce://market  (emergent cell.registry discovery)
  Install: ce-installer wizard
  GPU:     ce-gpu-fabric probe
  OTA:     ce-ota status --target-root /

EOF
printf 'ce-os 2026.12 (Sovereign Mesh) \\n \\l\n\n' > "${STAGE}/etc/issue"
printf 'ce-os 2026.12 (Sovereign Mesh)\n' > "${STAGE}/etc/issue.net"

# Install /etc/default/grub & /etc/grub.d/09_ce_os_custom for installed systems FIRST
if [ -x "${SCRIPT_DIR}/grub/ce-os-theme/install-grub-theme.sh" ]; then
  "${SCRIPT_DIR}/grub/ce-os-theme/install-grub-theme.sh" --root "$STAGE" --no-update >/dev/null
elif [ -f "${SCRIPT_DIR}/grub/ce-os-theme/theme.txt" ]; then
  cp -f "${SCRIPT_DIR}/grub/ce-os-theme/theme.txt" "${STAGE}/boot/grub/themes/ce-os/theme.txt"
fi
[ -f "${SCRIPT_DIR}/grub/ce-os-theme/menu_c.png" ] && cp -f "${SCRIPT_DIR}/grub/ce-os-theme/menu_c.png" "${STAGE}/boot/grub/themes/ce-os/terminal_box_c.png"

# Synthesize custom 1280x720 GRUB background.png combining the top UEFI bootloader chrome from
# boot-custom/previews/01-grub-boot.png (y=0..84) over the clean obsidian radial glow (y=84..720)
# so GRUB renders the exact custom header without overlapping menu text!
PREVIEW_PNG="${SCRIPT_DIR}/previews/01-grub-boot.png"
BASE_BG="${SCRIPT_DIR}/grub/ce-os-theme/background.png"
DEST_BG="${STAGE}/boot/grub/themes/ce-os/background.png"
if [ -f "$PREVIEW_PNG" ] && [ -f "$BASE_BG" ] && command -v python3 >/dev/null 2>&1; then
  python3 - "$PREVIEW_PNG" "$BASE_BG" "$DEST_BG" <<'PY' || cp -f "$BASE_BG" "$DEST_BG"
import struct, sys, zlib

def read_png(path):
    raw = open(path, "rb").read()
    assert raw[:8] == b"\x89PNG\r\n\x1a\n"
    pos, w, h, idat = 8, 0, 0, bytearray()
    while pos < len(raw):
        length, ctype = struct.unpack(">I4s", raw[pos:pos+8])
        data = raw[pos+8:pos+8+length]
        pos += 12 + length
        if ctype == b"IHDR":
            w, h, bd, ct = struct.unpack(">IIBB", data[:10])
            assert bd == 8 and ct == 6, f"expected 8-bit RGBA, got bd={bd} ct={ct}"
        elif ctype == b"IDAT":
            idat.extend(data)
        elif ctype == b"IEND":
            break
    decomp = zlib.decompress(bytes(idat))
    stride = w * 4
    rows = []
    i = 0
    for _ in range(h):
        ftype = decomp[i]
        row = bytearray(decomp[i+1:i+1+stride])
        i += 1 + stride
        if ftype == 1:
            for x in range(4, stride):
                row[x] = (row[x] + row[x-4]) & 0xFF
        elif ftype == 2 and rows:
            prev = rows[-1]
            for x in range(stride):
                row[x] = (row[x] + prev[x]) & 0xFF
        elif ftype == 3:
            prev = rows[-1] if rows else bytes(stride)
            for x in range(stride):
                a = row[x-4] if x >= 4 else 0
                row[x] = (row[x] + ((a + prev[x]) >> 1)) & 0xFF
        elif ftype == 4:
            prev = rows[-1] if rows else bytes(stride)
            for x in range(stride):
                a = row[x-4] if x >= 4 else 0
                b = prev[x]
                c = prev[x-4] if x >= 4 else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[x] = (row[x] + pr) & 0xFF
        rows.append(bytes(row))
    return w, h, rows

def write_png(path, w, h, rows):
    def chunk(ct, data):
        return struct.pack(">I", len(data)) + ct + data + struct.pack(">I", zlib.crc32(ct + data) & 0xFFFFFFFF)
    raw_scan = bytearray()
    for r in rows:
        raw_scan.append(0)
        raw_scan.extend(r)
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    out.extend(chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)))
    out.extend(chunk(b"IDAT", zlib.compress(bytes(raw_scan), 6)))
    out.extend(chunk(b"IEND", b""))
    open(path, "wb").write(out)

pw, ph, prows = read_png(sys.argv[1])
bw, bh, brows = read_png(sys.argv[2])
assert (pw, ph) == (bw, bh) == (1280, 720)
combined = prows[:84] + brows[84:]
write_png(sys.argv[3], bw, bh, combined)
PY
fi

if [ -f "${SCRIPT_DIR}/grub/ce-os-theme/unicode.pf2" ]; then
  cp -f "${SCRIPT_DIR}/grub/ce-os-theme/unicode.pf2" "${STAGE}/boot/grub/fonts/unicode.pf2"
fi

# Preserve our Entry #0 = ceinstall=1 themed grub.cfg
cp -f "${SCRIPT_DIR}/grub/ce-os-theme/grub-stick-ce-os.cfg" "${STAGE}/boot/grub/grub.cfg"

# Populate standalone GRUB bundle for direct copy to /Volumes/CEBOOT
cp -f "${STAGE}/boot/grub/themes/ce-os/"* "${GRUB_BUNDLE}/boot/grub/themes/ce-os/"
if [ -f "${STAGE}/boot/grub/fonts/unicode.pf2" ]; then
  cp -f "${STAGE}/boot/grub/fonts/unicode.pf2" "${GRUB_BUNDLE}/boot/grub/fonts/unicode.pf2"
fi
cp -f "${STAGE}/boot/grub/grub.cfg" "${GRUB_BUNDLE}/boot/grub/grub.cfg"

# SAFETY GUARD: NEVER mask lightdm.service or hijack display-manager.service to missing greetd!
if [ -L "${STAGE}/etc/systemd/system/lightdm.service" ] || [ -L "${STAGE}/etc/systemd/system/display-manager.service" ]; then
  echo "[bake-custom-os-layer | neon] FATAL: lightdm/display-manager override detected without verified Wayland compositor!" >&2
  exit 1
fi

# Enforce strict lowercase `ce-net` brand across all staged text assets (skins, tokens, scripts, desktop files)
python3 - "$STAGE" <<'PYEOF'
import os, sys
root = sys.argv[1]
text_exts = (".toml", ".json", ".css", ".js", ".desktop", ".conf", ".txt", ".sh", ".py", ".service", ".timer")
for dirpath, _dirs, files in os.walk(root):
    for fn in files:
        p = os.path.join(dirpath, fn)
        if os.path.islink(p):
            continue
        is_text = fn.endswith(text_exts) or "/usr/local/bin/" in p or "/etc/ce-os/" in p or "/opt/ce-os/cells/" in p
        if not is_text:
            continue
        try:
            raw = open(p, "rb").read()
            if b"\x00" in raw:
                continue
            txt = raw.decode("utf-8")
        except Exception:
            continue
        updated = txt.replace("CE-Net", "ce-net").replace("CE-NET", "ce-net")
        if updated != txt:
            open(p, "w", encoding="utf-8").write(updated)
PYEOF

# 10. Build deterministic zstd-compressed SquashFS layer
# Named zzzzzzz-ce-os-custom.squashfs (7 z's) so Debian live-boot stacks it lexically AFTER zzzzzz-compute.squashfs!
SQUASHFS_OUT="${OUT_DIR}/zzzzzzz-ce-os-custom.squashfs"
echo "[bake-custom-os-layer | neon] Building ${SQUASHFS_OUT} with mksquashfs (zstd, deterministic) ..."
rm -f "$SQUASHFS_OUT" "${SQUASHFS_OUT}.sha256" "${OUT_DIR}/zzzzzz-ce-os-custom.squashfs" "${OUT_DIR}/zzzzzz-ce-os-custom.squashfs.sha256"
# Never list an app or start a service whose program is not in the image; say which ones are missing
MISSING_LIST="${OUT_DIR}/missing-apps.txt"
: > "$MISSING_LIST"
while IFS= read -r entry; do
  for prog in $(sed -n 's/^Exec[A-Za-z]*=[-+!@:]*\(\/usr\/local\/bin\/[^ ]*\).*/\1/p' "$entry"); do
    if [ ! -e "${STAGE}${prog}" ] && [ ! -L "${STAGE}${prog}" ]; then
      echo "${prog##*/} ${entry#"$STAGE"}" >> "$MISSING_LIST"
      name="${entry##*/}"
      rm -f -- "$entry"
      find "${STAGE}/etc/systemd" -name "$name" -type l -delete
      break
    fi
  done
done < <(find "${STAGE}/etc/systemd" "${STAGE}/etc/xdg/autostart" "${STAGE}/usr/share/applications" -type f \( -name '*.service' -o -name '*.desktop' \))
if [ -s "$MISSING_LIST" ]; then
  echo "[bake-custom-os-layer | neon] WARN: left out, program not built:" >&2
  cat "$MISSING_LIST" >&2
fi

mksquashfs "$STAGE" "$SQUASHFS_OUT" \
  -noappend -all-root -comp zstd -Xcompression-level 15 -no-progress -processors 2 >/dev/null

SHA256="$(hash_file "$SQUASHFS_OUT")"
SIZE_BYTES="$(wc -c < "$SQUASHFS_OUT" | tr -d ' ')"
printf '%s  zzzzzzz-ce-os-custom.squashfs\n' "$SHA256" > "${SQUASHFS_OUT}.sha256"
# Backwards-compatible alias in out/
ln -sfn zzzzzzz-ce-os-custom.squashfs "${OUT_DIR}/zzzzzz-ce-os-custom.squashfs"
printf '%s  zzzzzz-ce-os-custom.squashfs\n' "$SHA256" > "${OUT_DIR}/zzzzzz-ce-os-custom.squashfs.sha256"

# Also package standalone OTA Dark Observatory desktop bundle for already-installed laptops
# Excludes __pycache__/*.pyc, bundles static-pie ce-ota + release-signer.pub, and guards optional paths for clean git archive builds!
OTA_DESKTOP_DIR="${OUT_DIR}/ota-channel"
mkdir -p "$OTA_DESKTOP_DIR"
OTA_DESKTOP_TAR="${OTA_DESKTOP_DIR}/ce-os-observatory-desktop.tar.gz"
OTA_EXTRA=()
for opt_path in \
  "win11-unified" \
  "ce-corner-island" \
  "ce-ai-openclaw/prompts/openclaw-ce-net-system.md" \
  "ce-ai-openclaw/.cell/dna.json" \
  "ce-launchpad/.cell/dna.json" \
  "zero-touch/ce-usb-bg-install.sh" \
  "zero-touch/ce-usb-bg-install.service" \
  "zero-touch/ce-device-heartbeat.sh" \
  "zero-touch/ce-device-heartbeat.service" \
  "zero-touch/ce-device-heartbeat.timer" \
  "zero-touch/ce-publish-cloud.sh" \
  "zero-touch/ce-bt-proxy.sh" \
  "zero-touch/pi-system-prompt.md" \
  "bt-tether/ce-bt-tether.service" \
  "cosmic-desktop" \
  "opencode" \
  "bt-mesh/mac-ce-bt-open.py" \
  "cells" \
  "skills" \
  "ota/release-signer.pub" \
  "out/ota-channel/release-signer.pub"; do
  [ -e "${SCRIPT_DIR}/${opt_path}" ] && OTA_EXTRA+=("$opt_path")
done
for ota_bin in ce-ota ce-bt-tether ce-bt-mesh ce-openrouter-bridge ce-resolve ce-market; do
  [ -x "${BIN_DIR}/${ota_bin}" ] && OTA_EXTRA+=("bin/linux-x86_64/${ota_bin}")
done
OTA_REPO_EXTRA=()
for rcell in cells/registry.oss-apps cells/ai.openclaw.tab cells/ui.launchpad.store; do
  [ -e "${REPO_ROOT}/${rcell}" ] && OTA_REPO_EXTRA+=("$rcell")
done
tar -C "${SCRIPT_DIR}" \
  --exclude='__pycache__' \
  --exclude='*.pyc' \
  --exclude='*.pyo' \
  -czf "$OTA_DESKTOP_TAR" \
  observatory-desktop/install-observatory-desktop-ota.sh \
  observatory-desktop/auth \
  observatory-desktop/wallpaper \
  observatory-desktop/icons \
  observatory-desktop/icon-theme \
  observatory-desktop/theme \
  observatory-desktop/theme-light \
  observatory-desktop/xfce4 \
  observatory-desktop/applications \
  observatory-desktop/scripts \
  zero-touch/ce-net-browser.sh \
  zero-touch/ce-deploy.sh \
  zero-touch/ce-cell-launch.sh \
  zero-touch/ce-desktop-always.sh \
  zero-touch/ce-desktop-always.service \
  zero-touch/ce-wifi-autoconnect.sh \
  zero-touch/ce-wifi-roam.sh \
  zero-touch/ce-wifi-roam.service \
  zero-touch/ce-wifi-roam.timer \
  ota/ce-ota-sync.sh \
  ota/ce-ota.service \
  ota/ce-ota.timer \
  ota/ce-ota-cache.service \
  ota/ce-ota-watchdog.service \
  ota/ce-observatory-ota-sync.service \
  "${OTA_EXTRA[@]}" \
  ${OTA_REPO_EXTRA[@]:+-C "${REPO_ROOT}" "${OTA_REPO_EXTRA[@]}"}
OTA_DESKTOP_SHA="$(hash_file "$OTA_DESKTOP_TAR")"
OTA_DESKTOP_BYTES="$(wc -c < "$OTA_DESKTOP_TAR" | tr -d ' ')"
printf '%s  ce-os-observatory-desktop.tar.gz\n' "$OTA_DESKTOP_SHA" > "${OTA_DESKTOP_TAR}.sha256"

# Regenerate Ed25519-signed OTA release-cache & latest-manifest.json on EVERY bake (matching live WAN URL & exact SHA-256)
mkdir -p "${OTA_DESKTOP_DIR}/release-cache"
cp -f "$OTA_DESKTOP_TAR" "${OTA_DESKTOP_DIR}/release-cache/${OTA_DESKTOP_SHA}.bin"
cp -f "$SQUASHFS_OUT" "${OTA_DESKTOP_DIR}/release-cache/${SHA256}.bin"
SIGNING_KEY_CAND="${CE_OTA_RELEASE_SIGNING_KEY:-}"
if [ -z "$SIGNING_KEY_CAND" ]; then
  for cand in \
    "${HOME:-/root}/.local/state/ce-os/foreman-root.key" \
    "${HOME:-/root}/.config/ce-os/ota/release-signer.key" \
    "/etc/ce-os/ota/release-signer.key" \
    "${OTA_DESKTOP_DIR}/release-signer.key"; do
    if [ -r "$cand" ]; then SIGNING_KEY_CAND="$cand"; break; fi
  done
fi
HOST_OTA_BIN="${CE_HOST_OTA_BIN:-}"
if [ -z "$HOST_OTA_BIN" ] && [ "$(uname -m)" = "x86_64" ] && [ -x "${BIN_DIR}/ce-ota" ]; then
  HOST_OTA_BIN="${BIN_DIR}/ce-ota"
fi
WAN_ARTIFACT_URL="${CE_OTA_WAN_ARTIFACT_URL:-https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/ce-os-observatory-desktop.tar.gz}"
if [ -n "$SIGNING_KEY_CAND" ] && [ -n "$HOST_OTA_BIN" ] && [ -x "$HOST_OTA_BIN" ]; then
  "$HOST_OTA_BIN" sign-manifest \
    --key "$SIGNING_KEY_CAND" \
    --tier shell-fabric \
    --component ce-os-observatory-desktop \
    --version "${LAYER_VERSION}" \
    --artifact "$OTA_DESKTOP_TAR" \
    --wan-url "$WAN_ARTIFACT_URL" \
    --reload ce-ota-cache.service \
    --out "${OTA_DESKTOP_DIR}/latest-manifest.json"
  cp -f "${OTA_DESKTOP_DIR}/latest-manifest.json" "${OTA_DESKTOP_DIR}/release-cache/latest-manifest.json"
  # Keep pinned release-signer.pub synchronized with the exact signer_pk_hex of latest-manifest.json
  sed -n 's/.*"signer_pk_hex"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "${OTA_DESKTOP_DIR}/latest-manifest.json" | head -n1 > "${OTA_DESKTOP_DIR}/release-signer.pub"
else
  echo "[bake-custom-os-layer | neon] WARN: CE_HOST_OTA_BIN or Ed25519 signing key unavailable on this build host; preserving any existing signed latest-manifest.json" >&2
fi

# Write layer metadata manifest
cat > "${OUT_DIR}/ce-os-custom-layer-manifest.json" <<EOF
{
  "author": "neon",
  "layer": "zzzzzzz-ce-os-custom.squashfs",
  "version": "${LAYER_VERSION}",
  "arch": "x86_64-unknown-linux-musl (static-pie)",
  "default_skin": "${DEFAULT_SKIN}",
  "size_bytes": ${SIZE_BYTES},
  "sha256": "${SHA256}",
  "ota_desktop_bundle": "ota-channel/ce-os-observatory-desktop.tar.gz",
  "ota_desktop_sha256": "${OTA_DESKTOP_SHA}",
  "binaries": [
    "/usr/local/bin/ce-wayland-shell",
    "/usr/local/bin/ce-installer",
    "/usr/local/bin/ce-ota",
    "/usr/local/bin/ce-gpu-fabric",
    "/usr/local/bin/ce-market",
    "/usr/local/bin/ce-comms",
    "/usr/local/bin/cell-registry",
    "/usr/local/bin/ce-datacenter-cell",
    "/usr/local/bin/ce-thermald",
    "/usr/local/bin/ce-bt-mesh",
    "/usr/local/bin/ce-openrouter-bridge",
    "/usr/local/bin/ce-resolve"
  ],
  "fleet_crates": [
    "ce-ai-openclaw",
    "ce-launchpad",
    "ce-chat",
    "ce-corner-island",
    "cosmic-desktop",
    "iced-apps",
    "bt-mesh",
    "bt-tether",
    "superapp-fulfill",
    "ce-jobs-app",
    "jobs-local",
    "mail-server",
    "openrouter-bridge",
    "opencode"
  ],
  "self_reproducing_cells": [
    "ai.openclaw.tab@1",
    "ui.launchpad.store@1",
    "registry.oss-apps@1",
    "ui.corner.island@1",
    "device.self-reproduce",
    "device.setup.universal",
    "device.limits.guard",
    "device.crash.telemetry",
    "net.bt.tether",
    "net.bt.mesh",
    "ai.llm.openrouter-bridge",
    "cloud.personal",
    "build.rust-farm",
    "browser.rust-fast",
    "android.waydroid"
  ],
  "bt_internet_pac_proxy": "PROXY 127.0.0.1:8118; DIRECT (http://127.0.0.1:8118/proxy.pac)",
  "masked_units": [],
  "display_manager": "System76 COSMIC pure-Rust Wayland auto-tiling desktop (drag-reorder, App Library Launchpad, Light/Dark OS theme switcher, ZERO desktop icons) + iced native Rust apps + NVIDIA GTX 1650 Ti 60-120 FPS",
  "wayland_session": "/usr/share/wayland-sessions/cosmic.desktop",
  "xsession": "/usr/share/xsessions/ce-os-observatory.desktop",
  "tokens": "/usr/local/share/ce-os/tokens/ce-os-observatory.json",
  "auth_policy": "/etc/ce-os/auth-policy.json (mode=approval_button, password_required=false, autologin=true)",
  "bwrap_hook": "/usr/local/bin/ce-bwrap-check",
  "enabled_units": [
    "ce-desktop-always.service",
    "ce-self-reproduce.service",
    "ce-self-reproduce.timer",
    "ce-openrouter-bridge.service",
    "ce-bt-mesh.service",
    "ce-thermald.service",
    "ce-bwrap-check.service",
    "ce-wifi-autoconnect.service",
    "ce-wifi-roam.timer",
    "ce-mesh-autojoin.service",
    "ce-market.service",
    "ce-gpu-fabric.service",
    "ce-comms.service",
    "ce-crash-report.timer",
    "ce-ota.timer",
    "ce-ota-watchdog.service",
    "ce-ota-cache.service",
    "ce-observatory-ota-sync.service",
    "ce-mail-server.service",
    "ce-jobs.service",
    "ce-fulfill.service",
    "ce-bt-tether.service"
  ],
  "grub_theme": "/boot/grub/themes/ce-os/theme.txt",
  "plymouth_theme": "ce-os",
  "os_pretty_name": "ce-os 2026.12 (Sovereign Mesh)"
}
EOF

# Remove uncompressed staging tree so disk stays spotless
rm -rf "$STAGE"

echo "[bake-custom-os-layer | neon] DONE!"
echo "  SquashFS: ${SQUASHFS_OUT} (${SIZE_BYTES} bytes)"
echo "  SHA-256:  ${SHA256}"
echo "  GRUB dir: ${GRUB_BUNDLE}"
