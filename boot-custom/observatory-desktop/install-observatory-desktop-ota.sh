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
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal" \
  "${R}/usr/local/share/ce-os/observatory-desktop/applications" \
  "${R}/usr/share/backgrounds/ce-os" \
  "${R}/usr/share/themes/CE-Observatory/gtk-3.0" \
  "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0" \
  "${R}/usr/share/themes/CE-Observatory/xfwm4" \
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

# 1. Planetary 1920x1080 Dark Observatory wallpaper
install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-observatory-planetary.png" \
  "${R}/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"

# 2. Custom CE-Observatory GTK3 + Xfwm4 theme
# CRITICAL: NEVER place settings.ini (containing gtk-theme-name=CE-Observatory) inside
# /usr/share/themes/CE-Observatory/gtk-3.0/ — GTK3 reloads gtk-theme-name recursively and hangs!
# Actively remove any stale theme-dir settings.ini from older OTA installs.
rm -f "${R}/usr/share/themes/CE-Observatory/gtk-3.0/settings.ini"
install -m 0644 "${SCRIPT_DIR}/theme/index.theme" "${R}/usr/share/themes/CE-Observatory/index.theme"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/gtk-3.0/gtk.css"
if [ -r "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0/gtk.css"
fi
install -m 0644 "${SCRIPT_DIR}/theme/xfwm4/themerc" "${R}/usr/share/themes/CE-Observatory/xfwm4/themerc"
cp -f "${SCRIPT_DIR}/theme/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Observatory/xfwm4/"
chmod 0644 "${R}/usr/share/themes/CE-Observatory/xfwm4/"*.xpm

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
install -m 0755 "${SCRIPT_DIR}/scripts/ce-approve.sh" "${R}/usr/local/bin/ce-approve"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-auth-policy.sh" "${R}/usr/local/bin/ce-auth-policy"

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
Name=ce-os 1080p Display Configuration
Comment=Sets default 1920x1080 resolution (if supported) with crisp 96 DPI and zero lag
Exec=/usr/local/bin/ce-set-display-1080p
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

# 9. Pre-populate /etc/skel (for all newly created users on fresh installs)
CE_OBSERVATORY_ASSETS="${R}/usr/local/share/ce-os/observatory-desktop" \
  HOME="${R}/etc/skel" \
  "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" --force --quiet

# 10. If installing onto a live system (no --root), refresh icon caches, apply to all existing users, and reload XFCE
if [ -z "${TARGET_ROOT}" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -q /usr/share/icons/CE-Observatory 2>/dev/null || true
    gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi
  /usr/local/bin/ce-apply-observatory-desktop --all-users --force
  echo "[install-observatory-desktop-ota] Live Dark Observatory desktop installed for all users."
fi
