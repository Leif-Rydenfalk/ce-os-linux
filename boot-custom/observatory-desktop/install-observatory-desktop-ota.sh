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
    *) echo "[install-observatory-desktop-ota | neon] unknown arg: $1" >&2; exit 1 ;;
  esac
done

R="${TARGET_ROOT}"

mkdir -p \
  "${R}/usr/local/bin" \
  "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal" \
  "${R}/usr/local/share/ce-os/observatory-desktop/applications" \
  "${R}/usr/share/backgrounds/ce-os" \
  "${R}/usr/share/themes/CE-Observatory/gtk-3.0" \
  "${R}/usr/share/themes/CE-Observatory/xfwm4" \
  "${R}/usr/share/icons/hicolor/scalable/apps" \
  "${R}/usr/share/applications" \
  "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/xdg/autostart" \
  "${R}/etc/profile.d" \
  "${R}/etc/environment.d" \
  "${R}/etc/skel/.config/gtk-3.0" \
  "${R}/etc/skel/.config/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/skel/.config/xfce4/panel" \
  "${R}/etc/skel/.config/xfce4/terminal" \
  "${R}/etc/skel/Desktop"

# 1. Planetary 1920x1080 Dark Observatory wallpaper
install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-observatory-planetary.png" \
  "${R}/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"

# 2. Custom CE-Observatory GTK3 + Xfwm4 theme
install -m 0644 "${SCRIPT_DIR}/theme/index.theme" "${R}/usr/share/themes/CE-Observatory/index.theme"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/gtk-3.0/gtk.css"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/settings.ini" "${R}/usr/share/themes/CE-Observatory/gtk-3.0/settings.ini"
install -m 0644 "${SCRIPT_DIR}/theme/xfwm4/themerc" "${R}/usr/share/themes/CE-Observatory/xfwm4/themerc"
cp -f "${SCRIPT_DIR}/theme/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Observatory/xfwm4/"
chmod 0644 "${R}/usr/share/themes/CE-Observatory/xfwm4/"*.xpm

# 3. Custom Dark Observatory SVG icons
cp -f "${SCRIPT_DIR}/icons/"*.svg "${R}/usr/share/icons/hicolor/scalable/apps/"
chmod 0644 "${R}/usr/share/icons/hicolor/scalable/apps/ce-obs-"*.svg

# 4. System-wide .desktop launchers + assets mirror for idempotent user/OTA sync
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/share/applications/"
chmod 0644 "${R}/usr/share/applications/ce-obs-"*.desktop
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/local/share/ce-os/observatory-desktop/applications/"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/settings.ini" "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0/settings.ini"
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf/"
install -m 0644 "${SCRIPT_DIR}/xfce4/whiskermenu-1.rc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/whiskermenu-1.rc"
install -m 0644 "${SCRIPT_DIR}/xfce4/terminal/terminalrc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal/terminalrc"

# 5. System-wide XDG XFCE4 defaults
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"
chmod 0644 "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"*.xml

# 6. Hardware Mesa / Vulkan GPU acceleration environment (zero software-only overrides)
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-profile.sh" "${R}/etc/profile.d/ce-os-gpu.sh"
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-env.conf" "${R}/etc/environment.d/60-ce-os-gpu.conf"

# 7. Wrapper scripts in /usr/local/bin
install -m 0755 "${SCRIPT_DIR}/scripts/ce-gpu-run.sh" "${R}/usr/local/bin/ce-gpu-run"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-set-display-1080p.sh" "${R}/usr/local/bin/ce-set-display-1080p"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-qwen4.sh" "${R}/usr/local/bin/ce-launch-qwen4"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-comms.sh" "${R}/usr/local/bin/ce-launch-comms"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-games.sh" "${R}/usr/local/bin/ce-launch-games"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-chrome.sh" "${R}/usr/local/bin/ce-launch-chrome"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-vscode.sh" "${R}/usr/local/bin/ce-launch-vscode"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-terminal.sh" "${R}/usr/local/bin/ce-launch-terminal"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" "${R}/usr/local/bin/ce-apply-observatory-desktop"

# 8. XDG Autostart (transforms startxfce4 automatically on first login & sets 1920x1080 every login)
cat > "${R}/etc/xdg/autostart/ce-observatory-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=CE-OS Dark Observatory Desktop
Comment=Applies Dark Observatory XFCE4 theme, dock, planetary wallpaper, 6 1-click shortcuts, and 1920x1080 display settings
Exec=/usr/local/bin/ce-apply-observatory-desktop --quiet
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

cat > "${R}/etc/xdg/autostart/ce-set-display-1080p.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=CE-OS 1080p Display Configuration
Comment=Sets default 1920x1080 resolution (if supported) with crisp 96 DPI and zero lag
Exec=/usr/local/bin/ce-set-display-1080p
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

# 9. Pre-populate /etc/skel (for all newly created users on fresh installs)
CE_OBSERVATORY_ASSETS="${R}/usr/local/share/ce-os/observatory-desktop" \
  HOME="${R}/etc/skel" \
  "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" --force --quiet

# 10. If installing onto a live system (no --root), refresh icon cache, apply to all existing users, and reload XFCE
if [ -z "${TARGET_ROOT}" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi
  /usr/local/bin/ce-apply-observatory-desktop --all-users --force
  echo "[install-observatory-desktop-ota | neon] Live Dark Observatory desktop installed for all users."
fi
