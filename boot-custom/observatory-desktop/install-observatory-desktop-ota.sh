#!/usr/bin/env bash
# [neon] author: neon — Install Dark Observatory XFCE4 Desktop into a target rootfs OR live installed laptop
# Used by BOTH:
#   1. boot-custom/bake-custom-os-layer.sh --root <staging-rootfs>  (fresh installs / SquashFS)
#   2. OTA / live laptop upgrade: sudo ./install-observatory-desktop-ota.sh [--root /]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""

while [ $# -gt 0 ]; do
  case "$1" in
    --root) TARGET_ROOT="${2:?missing path for --root}"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--root <target-rootfs>]"
      exit 0
      ;;
    *) echo "[install-observatory-desktop-ota] unknown arg: $1" >&2; exit 1 ;;
  esac
done

R="${TARGET_ROOT}"

mkdir -p \
  "${R}/usr/local/bin" \
  "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0" \
  "${R}/usr/local/share/ce-os/observatory-desktop/theme-light/gtk-3.0" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal" \
  "${R}/usr/local/share/ce-os/observatory-desktop/applications" \
  "${R}/usr/share/backgrounds/ce-os" \
  "${R}/usr/share/themes/CE-Observatory/gtk-3.0" \
  "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0" \
  "${R}/usr/share/themes/CE-Observatory/xfwm4" \
  "${R}/usr/share/themes/CE-Daylight/gtk-3.0" \
  "${R}/usr/share/themes/CE-Daylight/xfce-notify-4.0" \
  "${R}/usr/share/themes/CE-Daylight/xfwm4" \
  "${R}/usr/share/icons/CE-Observatory/scalable/apps" \
  "${R}/usr/share/icons/CE-Observatory/scalable/places" \
  "${R}/usr/share/icons/CE-Observatory/scalable/devices" \
  "${R}/usr/share/icons/hicolor/scalable/apps" \
  "${R}/usr/share/applications" \
  "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/xdg/autostart" \
  "${R}/etc/ce-os" \
  "${R}/etc/polkit-1/rules.d" \
  "${R}/etc/sudoers.d" \
  "${R}/etc/profile.d" \
  "${R}/etc/environment.d" \
  "${R}/etc/skel/.config/gtk-3.0" \
  "${R}/etc/skel/.config/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/skel/.config/xfce4/panel" \
  "${R}/etc/skel/.config/xfce4/terminal" \
  "${R}/etc/skel/Desktop"

# 1. Planetary 1920x1080 wallpapers (Light CE-Daylight default + Dark CE-Observatory switcher)
install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-observatory-planetary.png" \
  "${R}/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"
if [ -r "${SCRIPT_DIR}/wallpaper/ce-os-daylight-planetary.png" ]; then
  install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-daylight-planetary.png" \
    "${R}/usr/share/backgrounds/ce-os/ce-os-daylight-planetary.png"
fi

# 2. Custom CE-Observatory (Dark) + CE-Daylight (Light Default) GTK3 + Xfwm4 themes
# CRITICAL: NEVER place settings.ini inside /usr/share/themes/<theme>/gtk-3.0/!
rm -f "${R}/usr/share/themes/CE-Observatory/gtk-3.0/settings.ini" \
      "${R}/usr/share/themes/CE-Daylight/gtk-3.0/settings.ini"
install -m 0644 "${SCRIPT_DIR}/theme/index.theme" "${R}/usr/share/themes/CE-Observatory/index.theme"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/gtk-3.0/gtk.css"
if [ -r "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0/gtk.css"
fi
install -m 0644 "${SCRIPT_DIR}/theme/xfwm4/themerc" "${R}/usr/share/themes/CE-Observatory/xfwm4/themerc"
cp -f "${SCRIPT_DIR}/theme/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Observatory/xfwm4/"
chmod 0644 "${R}/usr/share/themes/CE-Observatory/xfwm4/"*.xpm

if [ -d "${SCRIPT_DIR}/theme-light" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme-light/index.theme" "${R}/usr/share/themes/CE-Daylight/index.theme"
  install -m 0644 "${SCRIPT_DIR}/theme-light/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Daylight/gtk-3.0/gtk.css"
  if [ -r "${SCRIPT_DIR}/theme-light/xfce-notify-4.0/gtk.css" ]; then
    install -m 0644 "${SCRIPT_DIR}/theme-light/xfce-notify-4.0/gtk.css" "${R}/usr/share/themes/CE-Daylight/xfce-notify-4.0/gtk.css"
  fi
  install -m 0644 "${SCRIPT_DIR}/theme-light/xfwm4/themerc" "${R}/usr/share/themes/CE-Daylight/xfwm4/themerc"
  cp -f "${SCRIPT_DIR}/theme-light/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Daylight/xfwm4/"
  chmod 0644 "${R}/usr/share/themes/CE-Daylight/xfwm4/"*.xpm
fi

# 3. Custom Dark Observatory Icon Theme (replaces stock blue Adwaita folders) + hicolor SVGs
if [ -d "${SCRIPT_DIR}/icon-theme/CE-Observatory" ]; then
  cp -a "${SCRIPT_DIR}/icon-theme/CE-Observatory/." "${R}/usr/share/icons/CE-Observatory/"
  chmod -R a+rX "${R}/usr/share/icons/CE-Observatory"
fi
cp -f "${SCRIPT_DIR}/icons/"*.svg "${R}/usr/share/icons/hicolor/scalable/apps/"
chmod 0644 "${R}/usr/share/icons/hicolor/scalable/apps/ce-obs-"*.svg

# 4. System-wide .desktop launchers + hide stock "About Xfce" entry + assets mirror
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/share/applications/"
chmod 0644 "${R}/usr/share/applications/ce-obs-"*.desktop
cat > "${R}/usr/share/applications/xfce4-about.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=About Xfce
Hidden=true
NoDisplay=true
EOF
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/local/share/ce-os/observatory-desktop/applications/"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/settings.ini" "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0/settings.ini"
if [ -r "${SCRIPT_DIR}/theme-light/gtk-3.0/settings.ini" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme-light/gtk-3.0/settings.ini" "${R}/usr/local/share/ce-os/observatory-desktop/theme-light/gtk-3.0/settings.ini"
fi
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf/"
install -m 0644 "${SCRIPT_DIR}/xfce4/whiskermenu-1.rc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/whiskermenu-1.rc"
install -m 0644 "${SCRIPT_DIR}/xfce4/terminal/terminalrc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal/terminalrc"

# 5. System-wide XDG XFCE4 defaults
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"
chmod 0644 "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"*.xml

# 6. Hardware Mesa / Vulkan GPU acceleration + 4K HiDPI environment (zero software-only overrides)
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-profile.sh" "${R}/etc/profile.d/ce-os-gpu.sh"
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-hidpi-profile.sh" "${R}/etc/profile.d/ce-os-hidpi.sh"
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-env.conf" "${R}/etc/environment.d/60-ce-os-gpu.conf"

# 7. Wrapper scripts in /usr/local/bin
install -m 0755 "${SCRIPT_DIR}/scripts/ce-gpu-run.sh" "${R}/usr/local/bin/ce-gpu-run"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-set-display-1080p.sh" "${R}/usr/local/bin/ce-set-display-1080p"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-workspace-launch.sh" "${R}/usr/local/bin/ce-workspace-launch"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-ws-place.py" "${R}/usr/local/bin/ce-ws-place.py"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-qwen4.sh" "${R}/usr/local/bin/ce-launch-qwen4"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-comms.sh" "${R}/usr/local/bin/ce-launch-comms"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-games.sh" "${R}/usr/local/bin/ce-launch-games"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-chrome.sh" "${R}/usr/local/bin/ce-launch-chrome"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-vscode.sh" "${R}/usr/local/bin/ce-launch-vscode"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-terminal.sh" "${R}/usr/local/bin/ce-launch-terminal"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" "${R}/usr/local/bin/ce-apply-observatory-desktop"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-theme.sh" "${R}/usr/local/bin/ce-theme"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-approve.sh" "${R}/usr/local/bin/ce-approve"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-auth-policy.sh" "${R}/usr/local/bin/ce-auth-policy"

# 7a. Default OS theme policy (Light / CE-Daylight default, live-switchable to Dark via ce-theme)
if [ ! -f "${R}/etc/ce-os/theme.json" ]; then
  cat > "${R}/etc/ce-os/theme.json" <<'EOF'
{
  "schema": "ce-os/theme@1",
  "mode": "light",
  "gtk_theme": "CE-Daylight",
  "xfwm_theme": "CE-Daylight"
}
EOF
  chmod 0644 "${R}/etc/ce-os/theme.json"
fi

# 7b. Passwordless auto-login + 1-Click Approval Button Auth Policy (strictly optional password)
if [ ! -f "${R}/etc/ce-os/auth-policy.json" ] && [ -r "${SCRIPT_DIR}/auth/auth-policy.json" ]; then
  install -m 0644 "${SCRIPT_DIR}/auth/auth-policy.json" "${R}/etc/ce-os/auth-policy.json"
fi
if [ -r "${SCRIPT_DIR}/auth/49-ce-os-approval.rules" ]; then
  install -m 0644 "${SCRIPT_DIR}/auth/49-ce-os-approval.rules" "${R}/etc/polkit-1/rules.d/49-ce-os-approval.rules"
fi
if [ -r "${SCRIPT_DIR}/auth/90-ce-os-approval.sudoers" ]; then
  # Only install passwordless sudoers when policy is not explicitly set to password_required=true
  if ! grep -q '"password_required"[[:space:]]*:[[:space:]]*true' "${R}/etc/ce-os/auth-policy.json" 2>/dev/null; then
    install -m 0440 "${SCRIPT_DIR}/auth/90-ce-os-approval.sudoers" "${R}/etc/sudoers.d/90-ce-os-approval"
  fi
fi

# 8. XDG Autostart (transforms startxfce4 automatically on first login & sets 1920x1080 every login)
cat > "${R}/etc/xdg/autostart/ce-observatory-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Dark Observatory Desktop
Comment=Applies Dark Observatory XFCE4 theme, dock, planetary wallpaper, 6 1-click shortcuts, and 1920x1080 display settings
Exec=/usr/local/bin/ce-apply-observatory-desktop --quiet
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

cat > "${R}/etc/xdg/autostart/ce-set-display-1080p.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Display & 4K HiDPI Configuration
Comment=Sets 1920x1080 if supported or automatic 2x 4K HiDPI scaling (WindowScalingFactor=2, cursor=40, GDK/QT/Chrome 2x)
Exec=/usr/local/bin/ce-set-display-1080p
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

cat > "${R}/etc/xdg/autostart/ce-workspace-launch.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Native iced Workspace Apps
Comment=Launches native Rust iced apps (ce-ops, ce-chat Kindly, ce-market-app) into System76 COSMIC auto-tiling grid
Exec=/usr/local/bin/ce-workspace-launch
X-GNOME-Autostart-enabled=true
EOF

# Remove stale legacy welcome browser autostart to match SquashFS (prevents duplicate browser launch!)
rm -f "${R}/etc/xdg/autostart/ce-net-browser-welcome.desktop"

# 9. Pre-populate /etc/skel (for all newly created users on fresh installs)
CE_OBSERVATORY_ASSETS="${R}/usr/local/share/ce-os/observatory-desktop" \
  HOME="${R}/etc/skel" \
  "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" --force --quiet

# 9b. Full SquashFS <-> OTA parity: install ALL bundled zero-touch scripts, ce-ota binary,
#     systemd units + .wants symlinks, LightDM autologin configs, and default.target!
PARENT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

# Install bundled static-pie ce-ota binary (matching target arch or offline --root staging)
if [ -x "${PARENT_DIR}/bin/linux-x86_64/ce-ota" ]; then
  if [ -n "$R" ] || [ "$(uname -m)" = "x86_64" ]; then
    install -m 0755 "${PARENT_DIR}/bin/linux-x86_64/ce-ota" "${R}/usr/local/bin/ce-ota"
  fi
fi

# Install ALL bundled zero-touch scripts (full parity with SquashFS)
for pair in \
  "ce-net-browser.sh:ce-net-browser" \
  "ce-wifi-autoconnect.sh:ce-wifi-autoconnect" \
  "ce-deploy.sh:ce-deploy" \
  "ce-cell-launch.sh:ce-cell-launch" \
  "ce-desktop-always.sh:ce-desktop-always" \
  "ce-wifi-roam.sh:ce-wifi-roam"; do
  src_name="${pair%%:*}"
  dst_name="${pair#*:}"
  if [ -r "${PARENT_DIR}/zero-touch/${src_name}" ]; then
    install -m 0755 "${PARENT_DIR}/zero-touch/${src_name}" "${R}/usr/local/bin/${dst_name}"
  fi
done

mkdir -p \
  "${R}/etc/systemd/system/graphical.target.wants" \
  "${R}/etc/systemd/system/multi-user.target.wants" \
  "${R}/etc/systemd/system/timers.target.wants" \
  "${R}/etc/lightdm/lightdm.conf.d" \
  "${R}/var/lib/lightdm/data" \
  "${R}/etc/ce-os/ota"
chmod 0750 "${R}/var/lib/lightdm/data" 2>/dev/null || true

if [ -r "${PARENT_DIR}/zero-touch/ce-desktop-always.service" ]; then
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-desktop-always.service" "${R}/etc/systemd/system/ce-desktop-always.service"
  ln -sfn /etc/systemd/system/ce-desktop-always.service "${R}/etc/systemd/system/graphical.target.wants/ce-desktop-always.service"
  ln -sfn /etc/systemd/system/ce-desktop-always.service "${R}/etc/systemd/system/multi-user.target.wants/ce-desktop-always.service"
fi
if [ -r "${PARENT_DIR}/zero-touch/ce-wifi-roam.timer" ]; then
  [ -r "${PARENT_DIR}/zero-touch/ce-wifi-roam.service" ] && install -m 0644 "${PARENT_DIR}/zero-touch/ce-wifi-roam.service" "${R}/etc/systemd/system/ce-wifi-roam.service"
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-wifi-roam.timer" "${R}/etc/systemd/system/ce-wifi-roam.timer"
  ln -sfn /etc/systemd/system/ce-wifi-roam.timer "${R}/etc/systemd/system/timers.target.wants/ce-wifi-roam.timer"
fi
if [ -r "${PARENT_DIR}/ota/ce-ota-sync.sh" ]; then
  install -m 0755 "${PARENT_DIR}/ota/ce-ota-sync.sh" "${R}/usr/local/bin/ce-ota-sync"
fi
for unit in ce-ota.service ce-ota.timer ce-ota-cache.service ce-ota-watchdog.service ce-observatory-ota-sync.service; do
  if [ -r "${PARENT_DIR}/ota/${unit}" ]; then
    install -m 0644 "${PARENT_DIR}/ota/${unit}" "${R}/etc/systemd/system/${unit}"
  fi
done
[ -f "${R}/etc/systemd/system/ce-ota.timer" ] && ln -sfn /etc/systemd/system/ce-ota.timer "${R}/etc/systemd/system/timers.target.wants/ce-ota.timer"
[ -f "${R}/etc/systemd/system/ce-ota-cache.service" ] && ln -sfn /etc/systemd/system/ce-ota-cache.service "${R}/etc/systemd/system/multi-user.target.wants/ce-ota-cache.service"
[ -f "${R}/etc/systemd/system/ce-ota-watchdog.service" ] && ln -sfn /etc/systemd/system/ce-ota-watchdog.service "${R}/etc/systemd/system/multi-user.target.wants/ce-ota-watchdog.service"
[ -f "${R}/etc/systemd/system/ce-observatory-ota-sync.service" ] && ln -sfn /etc/systemd/system/ce-observatory-ota-sync.service "${R}/etc/systemd/system/multi-user.target.wants/ce-observatory-ota-sync.service"

# Ensure graphical.target default + LightDM autologin configs exist in both --root and live modes
ln -sfn /lib/systemd/system/graphical.target "${R}/etc/systemd/system/default.target" 2>/dev/null || true
if [ -n "$R" ] && [ -x "${R}/usr/local/bin/ce-desktop-always" ]; then
  "${R}/usr/local/bin/ce-desktop-always" --root "$R" --quiet || true
fi

if [ ! -f "${R}/etc/ce-os/ota/channels.conf" ]; then
  cat > "${R}/etc/ce-os/ota/channels.conf" <<'EOF'
# ce-os Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN OTA config
# LAN cache peers are discovered emergently via ce://ota/cache (UDP multicast + cell.registry — zero hardcoded HTTP ports).
MANIFEST_URLS=https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/latest-manifest.json https://ce-net.com/ota/latest-manifest.json
CE_OTA_SEED_COUNT=10
EOF
  chmod 0644 "${R}/etc/ce-os/ota/channels.conf"
fi
if [ ! -f "${R}/etc/ce-os/ota/seed-laptops.conf" ]; then
  printf '# Optional explicit list of up to 10 designated OTA seed laptops (emergent ce://ota/cache endpoints or host:port)\n' > "${R}/etc/ce-os/ota/seed-laptops.conf"
  chmod 0644 "${R}/etc/ce-os/ota/seed-laptops.conf"
fi
if [ ! -s "${R}/etc/ce-os/ota/release-signer.pub" ]; then
  if [ -s "${PARENT_DIR}/ota/release-signer.pub" ]; then
    install -m 0644 "${PARENT_DIR}/ota/release-signer.pub" "${R}/etc/ce-os/ota/release-signer.pub"
  elif [ -s "${PARENT_DIR}/out/ota-channel/release-signer.pub" ]; then
    install -m 0644 "${PARENT_DIR}/out/ota-channel/release-signer.pub" "${R}/etc/ce-os/ota/release-signer.pub"
  fi
fi

# 10. If installing onto a live system (no --root), refresh icon caches, reconcile desktop autologin, enable/start ALL OTA & Wi-Fi units, apply to all existing users, and reload desktop
if [ -z "${TARGET_ROOT}" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -q /usr/share/icons/CE-Observatory 2>/dev/null || true
    gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi
  if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload 2>/dev/null || true
    systemctl enable --now \
      ce-desktop-always.service \
      ce-ota.timer \
      ce-wifi-roam.timer \
      ce-ota-cache.service \
      ce-ota-watchdog.service \
      ce-observatory-ota-sync.service 2>/dev/null || true
  fi
  [ -x "${PARENT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" ] && "${PARENT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" || true
  [ -x /usr/local/bin/ce-desktop-always ] && /usr/local/bin/ce-desktop-always || true
  /usr/local/bin/ce-apply-observatory-desktop --all-users --force
  echo "[install-observatory-desktop-ota] Live COSMIC + Daylight/Observatory desktop, autologin guard & remote OTA sync installed for all users."
fi
