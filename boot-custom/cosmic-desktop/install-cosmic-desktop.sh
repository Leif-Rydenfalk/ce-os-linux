#!/usr/bin/env bash
# [neon] install-cosmic-desktop.sh — Install System76 COSMIC Desktop + NVIDIA GTX 1650 Ti Layer
# Replaces XFCE + wmctrl polling hacks + HTML Observatory wrapper with pure Rust Wayland COSMIC.
#
# Usage:
#   ./install-cosmic-desktop.sh --root <stage-rootfs>   (SquashFS/chroot staging)
#   sudo ./install-cosmic-desktop.sh --install-packages (Live laptop APT provisioning of COSMIC + NVIDIA)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""
INSTALL_PACKAGES=0

while [ $# -gt 0 ]; do
  case "$1" in
    --root) TARGET_ROOT="${2:?missing path for --root}"; shift 2 ;;
    --install-packages) INSTALL_PACKAGES=1; shift ;;
    -h|--help)
      echo "Usage: $0 [--root <target-rootfs>] [--install-packages]"
      exit 0
      ;;
    *) echo "[install-cosmic-desktop] unknown arg: $1" >&2; exit 2 ;;
  esac
done

R="${TARGET_ROOT%/}"

mkdir -p \
  "${R}/usr/local/bin" \
  "${R}/usr/local/share/ce-os/cosmic-desktop" \
  "${R}/usr/share/wayland-sessions" \
  "${R}/usr/share/applications" \
  "${R}/etc/skel/.config" \
  "${R}/etc/xdg/autostart" \
  "${R}/etc/ce-os" \
  "${R}/etc/systemd/system"

# 1. Install COSMIC scripts & NVIDIA GTX 1650 Ti configurator
install -m 0755 "${SCRIPT_DIR}/ce-cosmic-session.sh" "${R}/usr/local/bin/ce-cosmic-session"
install -m 0755 "${SCRIPT_DIR}/ce-cosmic-apply.sh" "${R}/usr/local/bin/ce-cosmic-apply"
install -m 0755 "${SCRIPT_DIR}/ce-nvidia-gtx1650ti.sh" "${R}/usr/local/bin/ce-nvidia-gtx1650ti"
install -m 0755 "${SCRIPT_DIR}/install-cosmic-desktop.sh" "${R}/usr/local/share/ce-os/cosmic-desktop/install-cosmic-desktop.sh"

# 2. Configure NVIDIA GTX 1650 Ti Wayland 60-120 FPS kernel + env configs
"${SCRIPT_DIR}/ce-nvidia-gtx1650ti.sh" --configure --root "${R:-/}"

# 3. Install Wayland COSMIC session descriptor
cat > "${R}/usr/share/wayland-sessions/cosmic.desktop" <<'EOF'
[Desktop Entry]
Name=ce-os COSMIC (Wayland)
Comment=System76 COSMIC pure-Rust Wayland auto-tiling desktop for ce-os (60-120 FPS)
Exec=/usr/local/bin/ce-cosmic-session
Type=Application
DesktopNames=COSMIC
EOF
chmod 0644 "${R}/usr/share/wayland-sessions/cosmic.desktop"

# 4. Install native iced Rust App Library Launchpad entries (ZERO desktop icons!)
cat > "${R}/usr/share/applications/ce-launchpad.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Start · Launchpad & App Store
GenericName=Unified Launchpad + Open-Source App Store
Comment=Windows-11 Light Start Menu: all installed local apps, 65+ open-source office & design apps & ce-net .cell/ store
Exec=/usr/local/bin/ce-launchpad
Icon=ce-obs-menu
Terminal=false
Categories=System;Utility;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-ai-openclaw.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=AI · OpenClaw
GenericName=OpenClaw Local, Mesh & Frontier AI
Comment=Dedicated AI tab: 1-click OpenClaw onboarding, free local Qwen4/SmolLM2 + mesh peers + instant M-Pesa QR/STK top-up
Exec=/usr/local/bin/ce-ai-openclaw
Icon=ce-obs-qwen4
Terminal=false
Categories=Network;Development;Utility;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-ops.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=ce-os Ops Cockpit
GenericName=System & Mesh Telemetry
Comment=Native iced Rust Ops Dashboard, NVIDIA GTX 1650 Ti 60-120 FPS monitor, Bluetooth & .cell/ launcher
Exec=/usr/local/bin/ce-ops
Icon=ce-obs-browser
Terminal=false
Categories=System;Utility;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-chat.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Kindly (AI & Foreman)
GenericName=Kindly AI Assistant & Ed25519 Comms
Comment=Native iced Rust Kindly AI/Foreman assistant (distinct from Leif human owner) + Qwen4/opencode builder
Exec=/usr/local/bin/ce-chat
Icon=ce-obs-qwen4
Terminal=false
Categories=Network;Chat;Development;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-market-app.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=ce-net Marketplace
GenericName=Open-Source .cell/ Marketplace
Comment=Native iced Rust Open-Source .cell/ Marketplace with account voting, feature ideas & 1-click launch
Exec=/usr/local/bin/ce-market-app
Icon=ce-obs-market
Terminal=false
Categories=System;PackageManager;Network;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-browser-rust.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Rust Fast Browser (Verso/Servo)
GenericName=ce:// Capability Browser
Comment=Instant-launch Verso/Servo Rust browser wired to net.uri.resolve (zero raw-IP ce://web links)
Exec=/usr/local/bin/ce-cell-launch start browser.rust-fast
Icon=ce-obs-browser
Terminal=false
Categories=Network;WebBrowser;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-cloud-personal.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Free Personal Cloud
GenericName=ce://cloud/personal
Comment=Instant-launch sovereign personal file & photo cloud .cell/ across your laptops
Exec=/usr/local/bin/ce-cell-launch start cloud.personal
Icon=ce-obs-market
Terminal=false
Categories=Network;FileTransfer;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-rust-farm.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Rust Build Farm
GenericName=ce://build/rust-farm
Comment=Instant-launch distributed Cargo + sccache Rust compilation farm .cell/
Exec=/usr/local/bin/ce-cell-launch start build.rust-farm
Icon=ce-obs-terminal
Terminal=false
Categories=Development;
StartupNotify=true
EOF

cat > "${R}/usr/share/applications/ce-waydroid.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Waydroid Android
GenericName=ce://android/waydroid
Comment=Instant-launch Waydroid Android container .cell/ running natively on COSMIC Wayland
Exec=/usr/local/bin/ce-cell-launch start android.waydroid
Icon=ce-obs-games
Terminal=false
Categories=System;Emulator;
StartupNotify=true
EOF

chmod 0644 \
  "${R}/usr/share/applications/ce-launchpad.desktop" \
  "${R}/usr/share/applications/ce-ai-openclaw.desktop" \
  "${R}/usr/share/applications/ce-ops.desktop" \
  "${R}/usr/share/applications/ce-chat.desktop" \
  "${R}/usr/share/applications/ce-market-app.desktop" \
  "${R}/usr/share/applications/ce-browser-rust.desktop" \
  "${R}/usr/share/applications/ce-cloud-personal.desktop" \
  "${R}/usr/share/applications/ce-rust-farm.desktop" \
  "${R}/usr/share/applications/ce-waydroid.desktop"

# 5. Pre-populate /etc/skel with pure COSMIC declarative configs (Light theme default, auto-tiling, ZERO desktop icons)
"${SCRIPT_DIR}/ce-cosmic-apply.sh" --home "${R}/etc/skel" --theme light
rm -f "${R}/etc/skel/Desktop/"*.desktop 2>/dev/null || true

# 6. Disable legacy XFCE + wmctrl polling autostart entries and enable Always-On Corner Island (`ui.corner.island@1`)
rm -f "${R}/etc/xdg/autostart/ce-grid-daemon.desktop" 2>/dev/null || true
cat > "${R}/etc/xdg/autostart/ce-corner-island.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Corner Island
Comment=Always-on bottom-right compute alert, real-time KES/USD earnings, live cgroups v2 throttle slider & global search
Exec=/usr/local/bin/ce-corner-island
X-GNOME-Autostart-enabled=true
NoDisplay=true
EOF
chmod 0644 "${R}/etc/xdg/autostart/ce-corner-island.desktop"

# 7. Write desktop profile marker
cat > "${R}/etc/ce-os/desktop-profile.json" <<'EOF'
{
  "schema": "ce-os/desktop-profile@2",
  "desktop": "cosmic",
  "compositor": "cosmic-comp",
  "protocol": "wayland",
  "toolkit": "iced",
  "autotile": true,
  "drag_reorder": true,
  "app_library_launchpad": true,
  "desktop_icons": false,
  "default_theme": "light",
  "target_fps": "60-120",
  "xfce_retired": true,
  "wmctrl_hacks_retired": true,
  "html_observatory_wrapper_retired": true
}
EOF
chmod 0644 "${R}/etc/ce-os/desktop-profile.json"

# 8. Optional live package provisioning on real x86_64 Debian/Pop!_OS laptops
if [ "$INSTALL_PACKAGES" -eq 1 ]; then
  if [ "$(id -u)" -ne 0 ]; then
    echo "[install-cosmic-desktop] ERROR: --install-packages requires root" >&2
    exit 1
  fi
  export DEBIAN_FRONTEND=noninteractive
  echo "[install-cosmic-desktop] Provisioning System76 COSMIC Wayland Desktop + NVIDIA GTX 1650 Ti driver..."
  apt-get update -y || true
  apt-get install -y --no-install-recommends \
    cosmic-session \
    cosmic-comp \
    cosmic-panel \
    cosmic-launcher \
    cosmic-app-library \
    cosmic-applets \
    cosmic-bg \
    cosmic-settings \
    cosmic-settings-daemon \
    cosmic-term \
    cosmic-files \
    cosmic-notifications \
    cosmic-osd \
    cosmic-randr \
    xdg-desktop-portal-cosmic \
    bluez \
    bluez-tools || {
      echo "[install-cosmic-desktop] NOTE: Add System76 COSMIC / Pop!_OS 24.04 or Debian Trixie COSMIC apt source if packages are absent in bookworm base." >&2
    }

  # Remove legacy XFCE + wmctrl polling hacks once cosmic-session is verified present
  if command -v cosmic-session >/dev/null 2>&1 && command -v cosmic-comp >/dev/null 2>&1; then
    apt-get purge -y xfce4 xfce4-panel xfwm4 xfdesktop4 wmctrl 2>/dev/null || true
    apt-get autoremove -y 2>/dev/null || true
  fi

  # Install NVIDIA GTX 1650 Ti driver if NVIDIA GPU is present
  "${SCRIPT_DIR}/ce-nvidia-gtx1650ti.sh" --install || true

  # Apply COSMIC config to all existing real users (UID >= 1000) and remove ~/Desktop/*.desktop
  while IFS=: read -r uname _ uid _ _ uhome ushell; do
    [ "${uid:-0}" -ge 1000 ] && [ "${uid:-0}" -lt 60000 ] || continue
    case "$ushell" in *nologin|*false) continue ;; esac
    [ -d "$uhome" ] || continue
    "${SCRIPT_DIR}/ce-cosmic-apply.sh" --user "$uname" --home "$uhome" || true
  done < /etc/passwd

  # Reconcile display manager to boot directly into COSMIC Wayland
  [ -x /usr/local/bin/ce-desktop-always ] && /usr/local/bin/ce-desktop-always || true
fi

echo "[install-cosmic-desktop] Installed System76 COSMIC Desktop + NVIDIA GTX 1650 Ti configs into ${R:-/}"
